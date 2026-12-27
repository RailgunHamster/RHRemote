//! A crashed UMDF display may stay stopped without a problem code until
//! the last device handle closes. Never issue a restart in that state.
use super::{
    check_protocol_compatible, is_valid_sudovda_instance_id, manager, open_device, ping_device,
    sudovda_instances,
};
use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use windows::{
    Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_DevNode_Status, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
        CM_PROB_FAILED_POST_START, CM_PROB_NEED_RESTART, CR_SUCCESS, DN_DRIVER_LOADED,
        DN_HAS_PROBLEM, DN_NEED_RESTART, DN_STARTED, DN_WILL_BE_REMOVED,
    },
    core::PCWSTR,
};

const REBOOT_REQUIRED: &str =
    "Windows requires a host restart to recover the SudoVDA virtual display";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Started,
    Releasing,
    Failed,
    RebootRequired,
}

fn classify(flags: u32, problem: u32) -> Option<State> {
    if flags & DN_WILL_BE_REMOVED.0 != 0 {
        return None;
    }
    // CM only defines the problem value when DN_HAS_PROBLEM is set.
    let problem = (flags & DN_HAS_PROBLEM.0 != 0).then_some(problem);
    if flags & DN_STARTED.0 != 0 {
        return problem.is_none().then_some(State::Started);
    }
    if flags & DN_NEED_RESTART.0 != 0 || problem == Some(CM_PROB_NEED_RESTART.0) {
        return Some(State::RebootRequired);
    }
    if problem.is_some() && problem != Some(CM_PROB_FAILED_POST_START.0) {
        return None;
    }
    if flags & DN_DRIVER_LOADED.0 != 0 {
        return Some(State::Releasing);
    }
    (problem == Some(CM_PROB_FAILED_POST_START.0)).then_some(State::Failed)
}

fn node_state(id: &str) -> Option<State> {
    let name: Vec<_> = id.encode_utf16().chain(Some(0)).collect();
    let mut node = 0;
    let mut flags = Default::default();
    let mut problem = Default::default();
    // SAFETY: name is NUL-terminated and the output buffers live through both calls.
    unsafe {
        if CM_Locate_DevNodeW(&mut node, PCWSTR(name.as_ptr()), CM_LOCATE_DEVNODE_NORMAL)
            != CR_SUCCESS
            || CM_Get_DevNode_Status(&mut flags, &mut problem, node, 0) != CR_SUCCESS
        {
            return None;
        }
    }
    classify(flags.0, problem.0)
}

fn unique_instance(candidates: &[(String, u32)]) -> Option<&str> {
    let [(id, flags)] = candidates else {
        return None;
    };
    (flags & 1 == 0 && is_valid_sudovda_instance_id(id)).then_some(id)
}

fn current(expected: &str) -> Option<State> {
    let ids = sudovda_instances();
    let id = unique_instance(&ids)?;
    (expected == id).then(|| node_state(id)).flatten()
}

pub(crate) fn failed_sudovda() -> Option<String> {
    let ids = sudovda_instances();
    let id = unique_instance(&ids)?;
    (node_state(id)? != State::Started).then(|| id.to_owned())
}

/// Only a fresh, confirmed post-start failure permits pnputil. If Windows
/// recovers on its own, the caller still checks the protocol and pings it.
fn needs_restart(
    mut query: impl FnMut() -> Option<State>,
    mut wait: impl FnMut(),
) -> Result<bool, String> {
    for attempt in 0..=20 {
        match query() {
            Some(State::Started) => return Ok(false),
            Some(State::Failed) => return Ok(true),
            Some(State::RebootRequired) => return Err(REBOOT_REQUIRED.into()),
            Some(State::Releasing) if attempt < 20 => wait(),
            Some(State::Releasing) => return Err("SudoVDA has not finished stopping".into()),
            None => return Err("SudoVDA status changed while releasing the old handle".into()),
        }
    }
    unreachable!()
}

/// The caller checks the peer reservation and holds the idle-stream admission gate.
pub(crate) fn recover_failed_sudovda(expected: &str) -> Result<(), String> {
    let mut guard = manager()
        .lock()
        .map_err(|_| "SudoVDA manager lock poisoned")?;
    match current(expected) {
        Some(State::RebootRequired) => return Err(REBOOT_REQUIRED.into()),
        Some(State::Releasing | State::Failed) => {}
        _ => return Err("SudoVDA status changed before recovery".into()),
    }
    if guard
        .last_restart
        .is_some_and(|last| last.elapsed() < Duration::from_secs(60))
    {
        return Err("SudoVDA did not recover after a recent restart".into());
    }
    {
        let device = guard
            .device
            .lock()
            .map_err(|_| "SudoVDA device lock poisoned")?;
        if device.as_ref().is_some_and(|h| ping_device(h).is_ok()) {
            return Err("SudoVDA still responds on the original handle".into());
        }
    }
    guard.close_device();
    if needs_restart(
        || current(expected),
        || std::thread::sleep(Duration::from_millis(100)),
    )? {
        let root = std::env::var_os("SystemRoot").ok_or("SystemRoot unavailable")?;
        if current(expected) != Some(State::Failed) {
            return Err("SudoVDA status changed before restart".into());
        }
        guard.last_restart = Some(Instant::now());
        let status = Command::new(Path::new(&root).join("System32\\pnputil.exe"))
            .args(["/restart-device", expected])
            .status()
            .map_err(|e| format!("Cannot restart SudoVDA after device problem 43: {e}"))?;
        if !status.success() {
            if status.code() == Some(3010) || current(expected) == Some(State::RebootRequired) {
                return Err(REBOOT_REQUIRED.into());
            }
            return Err(format!(
                "Cannot restart SudoVDA after device problem 43 ({status})"
            ));
        }
    }
    for _ in 0..16 {
        if let Ok(handle) = open_device() {
            check_protocol_compatible(&handle)?;
            if ping_device(&handle).is_ok() && current(expected) == Some(State::Started) {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("SudoVDA did not respond after device recovery".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_a_single_enabled_sudovda_instance() {
        let id = "ROOT\\DISPLAY\\0002".to_owned();
        assert_eq!(unique_instance(&[(id.clone(), 0)]), Some(id.as_str()));
        assert_eq!(unique_instance(&[]), None);
        assert_eq!(unique_instance(&[(id.clone(), 1)]), None);
        assert_eq!(unique_instance(&[(id.clone(), 0), (id, 0)]), None);
        assert_eq!(unique_instance(&[("PCI\\DISPLAY\\0001".into(), 0)]), None);
    }

    #[test]
    fn stopped_after_crash_is_not_permission_to_restart() {
        assert_eq!(classify(0x01802003, 0), Some(State::Releasing));
        assert_eq!(classify(0x01802003, 43), Some(State::Releasing));
        assert_eq!(classify(0x01802103, 0), Some(State::RebootRequired));
        assert_eq!(classify(0x01802501, 43), Some(State::RebootRequired));
        let mut trace = [0x01802003, 0x01802103, 0x01802501].into_iter();
        let result = needs_restart(|| classify(trace.next().unwrap(), 0), || {});
        assert_eq!(result, Err(REBOOT_REQUIRED.to_owned()));
    }

    #[test]
    fn wait_for_driver_exit_then_require_problem_43() {
        let mut trace = [(0x01802003, 0), (0x01802403, 43), (0x01802401, 43)].into_iter();
        let mut waits = 0;
        assert_eq!(
            needs_restart(
                || trace.next().and_then(|(f, p)| classify(f, p)),
                || waits += 1
            ),
            Ok(true)
        );
        assert_eq!(waits, 2);
        for problem in [0, 22, 10, 31] {
            assert_eq!(classify(DN_HAS_PROBLEM.0, problem), None);
        }
        assert_eq!(classify(DN_HAS_PROBLEM.0, 14), Some(State::RebootRequired));
        assert_eq!(classify(0, 43), None);
        assert_eq!(classify(DN_WILL_BE_REMOVED.0 | DN_HAS_PROBLEM.0, 43), None);
        assert_eq!(classify(DN_STARTED.0 | DN_HAS_PROBLEM.0, 43), None);
    }

    #[test]
    fn timeout_disappearance_or_spontaneous_recovery_never_request_restart() {
        let mut waits = 0;
        assert!(needs_restart(|| Some(State::Releasing), || waits += 1).is_err());
        assert_eq!(waits, 20);
        for next in [None, classify(DN_STARTED.0, 43)] {
            let mut trace = [Some(State::Releasing), next].into_iter();
            let result = needs_restart(|| trace.next().unwrap(), || {});
            if next.is_some() {
                assert_eq!(result, Ok(false));
            } else {
                assert!(result.is_err());
            }
        }
    }
}
