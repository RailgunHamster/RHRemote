//! Desktop clients share the base control model.
use serde_json::{Value, json};

pub(crate) fn extend(catalog: &mut Value) {
    let Some(rows) = catalog.as_array_mut() else { return };
    for row in rows.iter_mut() {
        let Some(platforms) = row["platforms"].as_array_mut() else { continue };
        if platforms.iter().any(|value| value == "windows") {
            for platform in ["linux", "macos"] {
                if !platforms.iter().any(|value| value == platform) {
                    platforms.push(json!(platform));
                }
            }
        }
    }
}
pub(crate) fn extend_actions(catalog:&mut Value) {
    let Some(rows)=catalog.as_array_mut() else{return};
    for (id,label,args) in [
        ("session.list","读取远程窗口",json!({})),
        ("session.state","读取指定远程窗口状态",json!({"sessionId":"session id"})),
        ("session.activate","切换到远程窗口",json!({"sessionId":"session id"})),
        ("session.close","关闭远程窗口",json!({"sessionId":"session id"})),
        ("session.action","操作指定远程窗口",json!({"sessionId":"session id","action":"stream action id","args":{}})),
        ("session.preferences","保存会话键盘偏好",json!({"sessionId":"session id","changes":{}})),
        ("window.activate","激活窗口",json!({})),
    ] {
        if !rows.iter().any(|row|row["id"]==id){rows.push(json!({"id":id,"label":label,"args":args,"platforms":["windows"]}));}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extends_desktop_operations_without_exposing_android_only_actions() {
        let mut rows = json!([{"id":"desktop","platforms":["windows"]},{"id":"touch","platforms":["android"]},{"id":"shared","platforms":["windows","android"]}]);
        extend(&mut rows); let once = rows.clone(); extend(&mut rows); assert_eq!(rows, once);
        assert_eq!(rows[0]["platforms"], json!(["windows","linux","macos"]));
        assert_eq!(rows[1]["platforms"], json!(["android"]));
        assert_eq!(rows[2]["platforms"], json!(["windows","android","linux","macos"]));
        let mut malformed = Value::Null; extend(&mut malformed); assert!(malformed.is_null());
    }
    #[test]
    fn linux_profile_copy_preserves_desktop_settings() {
        let profile = crate::Profile::default();
        let linux = crate::profile_fields(&profile, Some("linux"));
        let mut windows = crate::profile_fields(&profile, Some("windows"));
        // Native monitor selection is Windows-only. All shared fields, including
        // the last manual dimensions, must still agree in copy previews.
        if cfg!(windows) {
            let i = windows.iter().position(|f| f.key == "resolutionMode").unwrap();
            assert_eq!(windows.remove(i).value, "跟随本机屏幕");
        }
        assert_eq!(serde_json::to_value(linux).unwrap(), serde_json::to_value(windows).unwrap());
        let catalog = crate::catalog();
        let action = catalog.as_array().unwrap().iter().find(|row| row["id"]=="device.connect").unwrap();
        assert!(action["platforms"].as_array().is_none_or(|values| values.iter().any(|value| value=="linux")));
    }
}
