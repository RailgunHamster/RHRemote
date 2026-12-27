//! A display-only indirect adapter can advertise its backing GPU's PCI IDs,
//! memory and DXGI flags. Its own LUID cannot be used as a render preference.
use windows::{
    Wdk::Graphics::Direct3D::{
        D3DKMT_ADAPTERTYPE, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID,
        D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid,
        D3DKMTQueryAdapterInfo, KMTQAITYPE_ADAPTERTYPE,
    },
    Win32::{
        Foundation::LUID,
        Graphics::Dxgi::{
            CreateDXGIFactory1, DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
        },
    },
};

// The SDK exposes these D3DKMT_ADAPTERTYPE fields as a C bitfield. windows-rs
// projects the union's Value member, not the individual bitfield accessors.
const RENDER_SUPPORTED: u32 = 1 << 0;
const SOFTWARE_DEVICE: u32 = 1 << 2;
const INDIRECT_DISPLAY_DEVICE: u32 = 1 << 6;

fn adapter_type(luid: LUID) -> Option<u32> {
    let mut open = D3DKMT_OPENADAPTERFROMLUID {
        AdapterLuid: luid,
        hAdapter: 0,
    };
    // SAFETY: fresh output storage. The handle is only used synchronously for
    // the query below and is closed on both query success and query failure.
    if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) }.is_err() {
        return None;
    }
    let mut kind = D3DKMT_ADAPTERTYPE::default();
    let mut query = D3DKMT_QUERYADAPTERINFO {
        hAdapter: open.hAdapter,
        Type: KMTQAITYPE_ADAPTERTYPE,
        pPrivateDriverData: std::ptr::from_mut(&mut kind).cast(),
        PrivateDriverDataSize: size_of::<D3DKMT_ADAPTERTYPE>() as u32,
    };
    // SAFETY: the buffer and its exact size match the requested KMT query.
    let status = unsafe { D3DKMTQueryAdapterInfo(&mut query) };
    let _ = unsafe {
        D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: open.hAdapter,
        })
    };
    // SAFETY: the returned type is a 32-bit flags union. Read only on success.
    status.is_ok().then(|| unsafe { kind.Anonymous.Value })
}

fn try_candidates(
    candidates: impl Iterator<Item = (u32, DXGI_ADAPTER_DESC1)>,
    mut query: impl FnMut(LUID) -> Option<u32>,
    mut request: impl FnMut(LUID) -> bool,
) -> Option<(u32, LUID)> {
    for (index, desc) in candidates {
        let luid = desc.AdapterLuid;
        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 || luid == LUID::default() {
            continue;
        }
        let Some(flags) = query(luid) else {
            continue;
        };
        if flags & (RENDER_SUPPORTED | SOFTWARE_DEVICE | INDIRECT_DISPLAY_DEVICE)
            == RENDER_SUPPORTED
            && request(luid)
        {
            return Some((index, luid));
        }
    }
    None
}

/// Keep DXGI's ordering among verified hardware renderers. If none can be
/// verified, leave the existing OS/driver choice alone instead of guessing.
pub(super) fn request_preference(request: impl FnMut(LUID) -> bool) -> Option<(u32, LUID)> {
    let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok()?;
    let candidates = (0..)
        .map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok().map(|a| (i, a)))
        .filter_map(|(i, a)| unsafe { a.GetDesc1() }.ok().map(|d| (i, d)));
    try_candidates(candidates, adapter_type, request)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(id: u32) -> DXGI_ADAPTER_DESC1 {
        DXGI_ADAPTER_DESC1 {
            VendorId: 0x8086,
            DeviceId: 0xe20b,
            AdapterLuid: LUID {
                LowPart: id,
                HighPart: 0,
            },
            ..Default::default()
        }
    }

    #[test]
    fn same_pci_id_on_two_indirect_displays_and_one_renderer() {
        for order in [[1, 2, 3], [3, 1, 2]] {
            let mut sent = vec![];
            let choice = try_candidates(
                order
                    .into_iter()
                    .enumerate()
                    .map(|(i, id)| (i as u32, adapter(id))),
                |id| Some(if id.LowPart == 3 { 0b11 } else { 0b1000010 }),
                |id| {
                    sent.push(id.LowPart);
                    true
                },
            );
            assert_eq!(sent, [3]);
            assert_eq!(choice.unwrap().0, if order[0] == 3 { 0 } else { 2 });
        }
    }

    #[test]
    fn no_request_for_unverifiable_software_or_display_only_adapters() {
        let mut warp = adapter(6);
        warp.Flags = DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32;
        let adapters = [
            adapter(0),
            adapter(1),
            adapter(2),
            adapter(3),
            adapter(4),
            warp,
        ];
        let chosen = try_candidates(
            adapters.into_iter().map(|a| (0, a)),
            |id| match id.LowPart {
                1 => None,
                2 => Some(2),
                3 => Some(5),
                4 => Some(65),
                _ => panic!("unexpected kernel query"),
            },
            |_| panic!("no valid preference"),
        );
        assert_eq!(chosen, None);
    }

    #[test]
    fn try_next_verified_renderer_if_driver_rejects_first() {
        let mut sent = vec![];
        let selected = try_candidates(
            (1..=4).map(|n| (n - 1, adapter(n))),
            |id| if id.LowPart == 2 { None } else { Some(1) },
            |id| {
                sent.push(id.LowPart);
                id.LowPart == 3
            },
        );
        assert_eq!(sent, [1, 3]);
        assert_eq!(selected, Some((2, adapter(3).AdapterLuid)));
    }
}
