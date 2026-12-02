//! The browser can manage modules, but has no access to the application's control API.
use crate::{MAX_PACKAGE, action, package::hex};
use anyhow::{Result, anyhow, ensure};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const LIFETIME: Duration = Duration::from_secs(600);
struct Manager {
    root: PathBuf,
    url: String,
    expires: Instant,
}
static LAST: OnceLock<Mutex<Option<Manager>>> = OnceLock::new();

pub fn manager_url(root: &Path) -> Result<String> {
    let mut last = LAST
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| anyhow!("模块管理不可用"))?;
    if let Some(session) = last
        .as_ref()
        .filter(|s| s.root == root && Instant::now() < s.expires)
    {
        return Ok(session.url.clone());
    }
    let server = Server::http("127.0.0.1:0").map_err(|e| anyhow!("{e}"))?;
    let host = server.server_addr().to_string();
    let mut random = [0u8; 32];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| anyhow!("无法生成管理凭据"))?;
    let token = hex(&random);
    let url = format!("http://{host}/#{token}");
    let expires = Instant::now() + LIFETIME;
    let directory = root.to_owned();
    std::thread::Builder::new().name("rhremote-module-manager".into()).spawn(move ||{
        while let Some(left)=expires.checked_duration_since(Instant::now()){
            match server.recv_timeout(left){
                Ok(Some(mut req))=>{
                    let (code,kind,body)=serve(&mut req,&directory,&host,&token);
                    let mut response=Response::from_string(body).with_status_code(StatusCode(code));
                    for (key,value) in [
                        ("Content-Type",kind),("Referrer-Policy","no-referrer"),("Cache-Control","no-store"),
                        ("X-Content-Type-Options","nosniff"),("X-Frame-Options","DENY"),
                        ("Content-Security-Policy","default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")
                    ]{response.add_header(Header::from_bytes(key,value).unwrap());}
                    let _=req.respond(response);
                }
                _=>break,
            }
        }
    })?;
    *last = Some(Manager {
        url: url.clone(),
        root: root.to_owned(),
        expires,
    });
    Ok(url)
}
fn header<'a>(req: &'a Request, key: &str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(key))
        .map(|h| h.value.as_str())
}
fn serve(req: &mut Request, root: &Path, host: &str, token: &str) -> (u16, &'static str, String) {
    let denied = || (403, "text/plain", "访问被拒绝".into());
    if header(req, "Host") != Some(host) {
        return denied();
    }
    if req.method() == &Method::Get {
        return match req.url() {
            "/" => (
                200,
                "text/html; charset=utf-8",
                include_str!("manager.html").into(),
            ),
            "/manager.js" => (
                200,
                "text/javascript; charset=utf-8",
                include_str!("manager.js").into(),
            ),
            "/manager.css" => (200, "text/css", include_str!("manager.css").into()),
            _ => (404, "text/plain", String::new()),
        };
    }
    if req.method() != &Method::Post
        || req.url() != "/action"
        || header(req, "Origin") != Some(&format!("http://{host}"))
        || header(req, "Authorization") != Some(&format!("Bearer {token}"))
    {
        return denied();
    }
    let result = (|| -> Result<Value> {
        let limit = 2 * MAX_PACKAGE + 4096;
        ensure!(
            req.body_length().is_some_and(|n| n <= limit),
            "请求过大或缺少长度"
        );
        let mut body = Vec::new();
        req.as_reader()
            .take(limit as u64 + 1)
            .read_to_end(&mut body)?;
        let input: Value = serde_json::from_slice(&body)?;
        action(root, input["id"].as_str().unwrap_or(""), &input["args"])
    })();
    match result {
        Ok(data) => (
            200,
            "application/json",
            json!({"ok":true,"result":data}).to_string(),
        ),
        Err(e) => (
            400,
            "application/json",
            json!({"ok":false,"error":e.to_string()}).to_string(),
        ),
    }
}
