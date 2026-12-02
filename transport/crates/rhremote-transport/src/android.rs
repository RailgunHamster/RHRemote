//! JNI exposes application transport operations; the Android UI stays Java/View.
use crate::{Address, Client};
use jni::{
    JNIEnv,
    objects::{JClass, JString},
    sys::jstring,
};
use std::sync::{Mutex, OnceLock};
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhModules_abiNative(_:JNIEnv,_:JClass)->i32 { 1 }

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhModules_actionNative(
    mut env: JNIEnv, _: JClass, path: JString, id: JString, args: JString
) -> jstring {
    let result = (|| -> anyhow::Result<serde_json::Value> {
        let path:String=env.get_string(&path)?.into();
        let root=std::path::Path::new(&path);
        let id:String=env.get_string(&id)?.into();
        let args:String=env.get_string(&args)?.into();
        if id=="modules.open" {
            return Ok(serde_json::json!({"url":rhremote_cordis::manager_url(root)?}));
        }
        let args=serde_json::from_str(&args)?;
        rhremote_cordis::action(root,&id,&args)
    })();
    let response=match result {
        Ok(data)=>serde_json::json!({"ok":true,"result":data}),
        Err(e)=>serde_json::json!({"ok":false,"error":e.to_string()})
    };
    env.new_string(response.to_string()).map(JString::into_raw).unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhModules_rateNative(
    mut env:JNIEnv, _:JClass, path:JString, width:i32,height:i32,fps:i32,route:i32,ceiling:i32
)->i32{
    let Ok(path)=env.get_string(&path) else{return ceiling};
    let path:String=path.into();
    rhremote_cordis::starting_rate(std::path::Path::new(&path),rhremote_cordis::Budget{
        width:width.max(0) as u32,height:height.max(0) as u32,fps:fps.max(0) as u32,route,ceiling:ceiling.max(0) as u32
    }) as i32
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhModules_packetNative(
    mut env:JNIEnv, _:JClass, path:JString, width:i32,height:i32,fps:i32,route:i32,ceiling:i32
)->i32{
    let Ok(path)=env.get_string(&path) else{return ceiling};
    let path:String=path.into();
    let input=rhremote_cordis::Budget{width:width.max(0) as u32,height:height.max(0) as u32,fps:fps.max(0) as u32,
        route,ceiling:ceiling.max(0) as u32};
    rhremote_cordis::packet_size(std::path::Path::new(&path),input,input.ceiling) as i32
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhModules_officialNative(
    mut env:JNIEnv, _:JClass, path:JString, id:JString, package:JString
)->jstring {
    let result=(||->anyhow::Result<serde_json::Value>{
        let path:String=env.get_string(&path)?.into();
        let root=std::path::Path::new(&path);
        let id:String=env.get_string(&id)?.into();
        if id.is_empty(){return Ok(serde_json::json!(rhremote_cordis::official_targets(root)?));}
        let package:String=env.get_string(&package)?.into();
        rhremote_cordis::apply_official(root,&id,package.as_bytes())?;
        Ok(serde_json::json!({"ok":true}))
    })().unwrap_or_else(|e|serde_json::json!({"ok":false,"error":e.to_string()}));
    env.new_string(result.to_string()).map(JString::into_raw).unwrap_or(std::ptr::null_mut())
}
static CLIENT: OnceLock<Mutex<Option<Client>>> = OnceLock::new();
static ATTEMPTS: OnceLock<crate::cancellation::Attempts> = OnceLock::new();

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhTunnel_identityNative(
    mut env: JNIEnv,
    _class: JClass,
    path: JString,
) -> jstring {
    let result = (|| -> anyhow::Result<String> {
        let path: String = env.get_string(&path)?.into();
        Ok(crate::key(std::path::Path::new(&path))?
            .public()
            .to_string())
    })();
    let value = match result {
        Ok(id) => serde_json::json!({"ok":true,"endpointId":id}),
        Err(error) => serde_json::json!({"ok":false,"error":error.to_string()}),
    };
    env.new_string(value.to_string())
        .map(JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhTunnel_startNative(
    mut env: JNIEnv,
    _class: JClass,
    key: JString,
    peer: JString,
    relay: JString,
    relay_only: jni::sys::jboolean,
    attempt_id: jni::sys::jlong,
    upstream_proxy: JString,
) -> jstring {
    let result = (|| -> anyhow::Result<serde_json::Value> {
        let key: String = env.get_string(&key)?.into();
        let peer: String = env.get_string(&peer)?.into();
        let relay: String = env.get_string(&relay)?.into();
        let proxy:String=env.get_string(&upstream_proxy)?.into();
        let attempt = ATTEMPTS.get_or_init(Default::default).begin(attempt_id as u64)?;
        let mut slot = CLIENT
            .get_or_init(|| Mutex::new(None))
            .lock()
            .map_err(|_| anyhow::anyhow!("Transport unavailable"))?;
        if slot.is_none() {
            *slot = Some(Client::new()?);
        }
        slot.as_mut().unwrap().set_upstream_proxy(if proxy.is_empty(){None}else{Some(proxy)})?;
        let info = slot.as_mut().unwrap().start_cancelable(
            std::path::Path::new(&key),
            Address {
                endpoint_id: peer,
                relay_url: relay,
            },
            relay_only != 0,
            attempt.token(),
        )?;
        Ok(serde_json::json!({"ok":true,"result":info}))
    })();
    let reply =
        result.unwrap_or_else(|error| serde_json::json!({"ok":false,"error":error.to_string(),"retryable":crate::startup_retryable(&error)}));
    env.new_string(reply.to_string())
        .map(JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhTunnel_cancelStartNative(
    _env: JNIEnv,
    _class: JClass,
    attempt_id: jni::sys::jlong,
    upstream_proxy: JString,
) {
    ATTEMPTS.get_or_init(Default::default).cancel(attempt_id as u64);
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_limelight_rhremote_RhTunnel_stopNative(
    _env: JNIEnv,
    _class: JClass,
) {
    if let Some(slot) = CLIENT.get() {
        if let Ok(mut client) = slot.lock() {
            if let Some(client) = client.as_mut() {
                client.stop();
            }
        }
    }
}
