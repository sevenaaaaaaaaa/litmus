//! Remote account metadata stays on this device; credentials use the encrypted vault.
use super::*;
use std::path::{Component, Path, PathBuf};

const SECRET: &str = "litmus_remote_token";

pub(super) fn account(root: &Path) -> Value {
    std::fs::read(root.join(".litmus/local/remote.json"))
        .ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}))
}

fn token_path(root: &Path) -> PathBuf {
    root.join(".litmus/local/remote-token")
}

fn write_private(path: &Path, value: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("没有父目录")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(".{}.tmp-{}", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    std::fs::write(&tmp, value).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| { let _ = std::fs::remove_file(&tmp); e.to_string() })
}

/// 登录 token 单独放一份（0600），不进加密凭证库：
/// 凭证库锁着也照样能用账号密码登录、下次打开直接复用 token，不会退化成每次都要恢复码。
pub(super) fn token(root: &Path) -> Option<String> {
    if let Ok(s) = std::fs::read_to_string(token_path(root)) {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    // 旧安装：token 在加密凭证库里。读到就搬出来，之后不再依赖凭证库是否锁着。
    let old = kernel_core::secrets::get(root, SECRET)?;
    let _ = write_private(&token_path(root), &old);
    Some(old)
}

pub(super) fn remember(root: &Path, server: &str, user: &str, token: &str) -> Result<bool, String> {
    write_private(&token_path(root), token)?;
    std::fs::write(root.join(".litmus/local/remote.json"), serde_json::to_vec(&json!({"server":server, "user":user, "token_saved": true})).unwrap())
        .map_err(|e| e.to_string())?;
    Ok(true)
}

pub(super) async fn status(State(st): State<Arc<AppState>>, h: HeaderMap) -> impl IntoResponse {
    if let Err(e) = check_token(&st, &h) { return e.into_response(); }
    if let Err(e) = desktop_guard(&st) { return e.into_response(); }
    let k = st.kernel.lock().unwrap();
    let mut a = account(&k.vault.root);
    let has_token = token(&k.vault.root).is_some();
    a["connected"] = json!(has_token);
    // token_saved=false：这次登录成功但凭证库锁着，token 只在内存，重开要再登录一次。
    if a.get("token_saved").is_none() { a["token_saved"] = json!(has_token); }
    Json(a).into_response()
}

pub(super) async fn disconnect(State(st): State<Arc<AppState>>, h: HeaderMap) -> impl IntoResponse {
    if let Err(e) = check_token(&st, &h) { return e.into_response(); }
    if let Err(e) = desktop_guard(&st) { return e.into_response(); }
    if st.pull.lock().unwrap().active { return err(StatusCode::CONFLICT, "正在同步，请完成后再退出登录").into_response(); }
    let k = st.kernel.lock().unwrap();
    // 旧副本可能在凭证库里：顺手清掉；锁着就跳过（文件里的那份才是现在用的）。
    let rows: Vec<Value> = secrets_load(&k.vault.root).into_iter()
        .filter(|r| r["name"].as_str() != Some(SECRET)).collect();
    let _ = secrets_save(&k.vault.root, &rows);
    let _ = std::fs::remove_file(token_path(&k.vault.root));
    let path = k.vault.root.join(".litmus/local/remote.json");
    if let Err(e) = std::fs::remove_file(path) {
        if e.kind() != std::io::ErrorKind::NotFound { return err(StatusCode::INTERNAL_SERVER_ERROR, e).into_response(); }
    }
    Json(json!({"ok":true})).into_response()
}

pub(super) fn valid_path(path: &str) -> bool {
    path.starts_with("Notes/") && !path.contains('\\') && !path.contains('\0')
        && Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
        && Path::new(path).extension().is_some_and(|x| x.eq_ignore_ascii_case("md") || x.eq_ignore_ascii_case("html"))
}

fn hash(bytes: &[u8]) -> String { hex::encode(Sha256::digest(bytes)) }

/// 原子落盘：先写同目录临时文件再 rename，内核随时读到的都是完整文件。
fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dest.parent().ok_or("目标没有父目录")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(".{}.tmp-{}", dest.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dest).map_err(|e| { let _ = std::fs::remove_file(&tmp); e.to_string() })
}

fn fingerprint_path(root: &Path, server: &str, path: &str) -> PathBuf {
    root.join(".litmus/local/remote-meta").join(hash(format!("{server}\n{path}").as_bytes()))
}
fn key(server: &str, path: &str) -> String { hash(format!("{server}\n{path}").as_bytes()) }
fn hash_file(root: &Path, server: &str, path: &str) -> PathBuf { root.join(".litmus/local/remote-hashes").join(key(server, path)) }
fn base_file(root: &Path, server: &str, path: &str) -> PathBuf { root.join(".litmus/local/remote-base").join(key(server, path)) }

/// 上次同步记下的远端指纹（size:mtime）与本地文件都在，且远端没变 → 不必再下载。
pub(super) fn unchanged(root: &Path, server: &str, path: &str, remote: &str) -> bool {
    if !root.join(path).is_file() { return false; }
    hash_file(root, server, path).is_file() && std::fs::read_to_string(fingerprint_path(root, server, path)).ok().as_deref() == Some(remote)
}

/// 上次两边一致的那一版的哈希（冲突判定、远端删除的前提）。
pub(super) fn baseline(root: &Path, server: &str, path: &str) -> Option<String> {
    std::fs::read_to_string(hash_file(root, server, path)).ok()
}

/// 记下「两边一致」的这一版：哈希给冲突判定，正文给三方合并，路径给删除传播。
pub(super) fn set_baseline(root: &Path, server: &str, path: &str, text: &str) -> Result<(), String> {
    let h = hash(text.as_bytes());
    let entry = json!({"server": server, "path": path, "hash": h, "text": text});
    write_atomic(&base_file(root, server, path), entry.to_string().as_bytes())?;
    write_atomic(&hash_file(root, server, path), h.as_bytes())
}

/// 这篇两边都不再有：忘掉同步记录，之后谁再建同名都当新文档。
pub(super) fn clear_baseline(root: &Path, server: &str, path: &str) {
    for p in [hash_file(root, server, path), base_file(root, server, path), fingerprint_path(root, server, path)] {
        let _ = std::fs::remove_file(p);
    }
}

/// 基线正文（只在与基线哈希对得上时给出，旧版本同步过的文档没有正文）。
fn base_text(root: &Path, server: &str, path: &str) -> Option<String> {
    let v: Value = serde_json::from_slice(&std::fs::read(base_file(root, server, path)).ok()?).ok()?;
    let text = v.get("text")?.as_str()?.to_string();
    (baseline(root, server, path)? == hash(text.as_bytes())).then_some(text)
}

/// 和这台服务器同步过的全部路径（删除传播只看这些：没同步过的本机新文档不会被当成「远端删了」）。
pub(super) fn synced_paths(root: &Path, server: &str) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(root.join(".litmus/local/remote-base")) else { return Vec::new() };
    let mut out: Vec<String> = rd.flatten()
        .filter_map(|e| serde_json::from_slice::<Value>(&std::fs::read(e.path()).ok()?).ok())
        .filter(|v| v.get("server").and_then(|s| s.as_str()) == Some(server))
        .filter_map(|v| v.get("path").and_then(|p| p.as_str()).map(String::from))
        .filter(|p| valid_path(p))
        .collect();
    out.sort();
    out
}

/// 三方合并（按行）：base 是上次两边一致的那版。两边改的地方不重叠就合在一起；
/// 撞在同一处就放弃，交回冲突副本由人来挑。HTML 不按行合（标签挤在一行，合了也不可信）。
pub(super) fn merge3(path: &str, base: &str, local: &str, remote: &str) -> Option<String> {
    if !path.to_ascii_lowercase().ends_with(".md") { return None; }
    diffy::merge(base, local, remote).ok()
}

/// 本机 Notes/ 下可同步的文档（Notes/*.md|html），跳过软链、点文件与冲突副本
/// （「-远端冲突-」「-本机冲突-」是同步机制自己的产物，双方版本都在里面，永不推送），
/// 相对路径有序。
pub(super) fn local_docs(root: &Path) -> Vec<String> {
    let notes = root.join("Notes");
    let mut out = Vec::new();
    let mut stack = vec![notes];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
            let name = entry.file_name().to_string_lossy().to_string();
            if meta.is_symlink() { continue; }
            if meta.is_dir() {
                if !name.starts_with('.') { stack.push(entry.path()); }
                continue;
            }
            if name.contains("-远端冲突-") || name.contains("-本机冲突-") { continue; }
            let entry_path = entry.path();
            let Ok(rel_path) = entry_path.strip_prefix(root) else { continue };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if valid_path(&rel) { out.push(rel); }
        }
    }
    out.sort();
    out
}

/// 本机改动在服务器上的落点：两边都改过（或从未拉过远端就有同名）→ 以「本机冲突副本」
/// 名义另传一份，远端原文不动；正常上传 → 远端原文被本机版本接替（有 x-base-hash 护着）。
fn conflict_path(path: &str, content_hash: &str) -> String {
    let p = Path::new(path);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = p.extension().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let dir = p.parent().map(|d| format!("{}/", d.to_string_lossy())).unwrap_or_default();
    if ext.is_empty() { format!("{dir}{stem}-本机冲突-{}", &content_hash[..12]) }
    else { format!("{dir}{stem}-本机冲突-{}.{ext}", &content_hash[..12]) }
}

enum Upload { Done, Conflict(Option<String>), Failed }

/// 单篇上传。Conflict=远端已被别处改过（服务器 409，带回远端现内容），Failed=网络/服务器错误。
async fn upload_doc(
    client: &reqwest::Client, server: &str, rtoken: &str,
    path: &str, source: &str, base: Option<&str>,
) -> Upload {
    let mut req = client.put(format!("{server}/doc"))
        .query(&[("path", path)])
        .header("x-litmus-token", rtoken)
        .header("content-type", "text/markdown; charset=utf-8");
    // x-base-hash：上次同步时远端的内容哈希。远端已被别的设备改过就 409，交回现内容。
    // 新增的本机文件给哨兵值：远端真有同名（没见过）就 409 走冲突，绝不盲盖。
    if let Some(b) = base { req = req.header("x-base-hash", b); }
    match req.body(source.to_string()).send().await {
        Ok(resp) if resp.status() == StatusCode::CONFLICT => {
            let cur = resp.json::<Value>().await.ok().and_then(|v| v.get("source").and_then(|s| s.as_str()).map(String::from));
            Upload::Conflict(cur)
        }
        Ok(resp) if resp.status().is_success() => Upload::Done,
        _ => Upload::Failed,
    }
}

/// 取远端一篇的正文：Ok(None)=远端没有这篇，Err=网络/服务器错误。
async fn fetch_doc(client: &reqwest::Client, server: &str, rtoken: &str, path: &str) -> Result<Option<String>, ()> {
    let resp = client.get(format!("{server}/doc")).query(&[("path", path)])
        .header("x-litmus-token", rtoken).send().await.map_err(|_| ())?;
    if resp.status() == StatusCode::NOT_FOUND { return Ok(None); }
    if !resp.status().is_success() { return Err(()); }
    let v: Value = resp.json().await.map_err(|_| ())?;
    Ok(v.get("source").and_then(|s| s.as_str()).map(String::from))
}

/// 单篇推送：0=本机没动，1=已上传，2=失败，3=以本机冲突副本上传，4=与远端改动自动合并后上传。
pub(super) async fn push_one(
    client: &reqwest::Client, server: &str, rtoken: &str, root: &Path,
    path: &str, manifest: &std::collections::HashMap<String, String>,
) -> (u8, u64) {
    let bytes = match std::fs::read(root.join(path)) { Ok(b) => b, Err(_) => return (0, 0) };
    let Ok(source) = std::str::from_utf8(&bytes) else { return (0, 0) };
    let local = hash(&bytes);
    let baseline = baseline(root, server, path);
    // 本机自我上次同步后没动过：不推。旧版本同步过、还没存基线正文的顺手补上（合并与删除传播要用）。
    if baseline.as_deref() == Some(local.as_str()) {
        if !base_file(root, server, path).is_file() { let _ = set_baseline(root, server, path, source); }
        return (0, 0);
    }
    // 主文档旁边还有没整理的「-远端冲突-」副本：说明上一轮两边都改过、冲突未决。
    // 这时本机主版本不下手（哪怕远端看起来没变），一律按冲突另传，远端原文不动，
    // 直到用户把副本整理掉。
    let dest = root.join(path);
    let has_unresolved = dest.parent().and_then(|d| std::fs::read_dir(d).ok())
        .map(|rd| {
            let prefix = format!("{}-远端冲突-", dest.file_stem().map(|s| s.to_string_lossy()).unwrap_or_default());
            rd.flatten().any(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        })
        .unwrap_or(false);
    let mut target = path.to_string();
    let mut base = baseline.clone().or_else(|| Some("litmus-push-new".into()));
    let mut is_conflict = false;
    if !has_unresolved && baseline.is_none() && manifest.contains_key(path) {
        // 从未同步过而远端已有同名：内容本来就一样（两台设备各有一份）就直接认作已同步
        if let Ok(Some(remote)) = fetch_doc(client, server, rtoken, path).await {
            if remote == source {
                let _ = set_baseline(root, server, path, source);
                return (0, 0);
            }
        }
    }
    if has_unresolved || (baseline.is_none() && manifest.contains_key(path)) {
        // 从未拉过而远端已有同名：没见过的远端内容也绝不覆盖
        target = conflict_path(path, &local);
        base = None;
        is_conflict = true;
        // 冲突副本名带本机内容哈希：远端清单里已有 = 这一版早就另传过了，不再重复上传
        if manifest.contains_key(&target) { return (0, 0); }
    }
    for attempt in 0..2u8 {
        match upload_doc(client, server, rtoken, &target, source, base.as_deref()).await {
            Upload::Done => {
                // 上传成功：基线记成刚推上去的内容，下次同步本机没动就不再推
                if !is_conflict { let _ = set_baseline(root, server, path, source); }
                return (if is_conflict { 3 } else { 1 }, bytes.len() as u64);
            }
            // 远端自我上次同步后也被改过：先试三方合并，改的地方不重叠就合成一版两边都换上；
            // 合不了再把本机版本以冲突副本另传，远端原文不动
            Upload::Conflict(remote) if !is_conflict => {
                let merged = remote.as_deref().zip(base_text(root, server, path))
                    .and_then(|(remote, b)| merge3(path, &b, source, remote).map(|m| (m, hash(remote.as_bytes()))));
                if let Some((m, remote_hash)) = merged {
                    if let Upload::Done = upload_doc(client, server, rtoken, path, &m, Some(&remote_hash)).await {
                        // 合并期间本机又改了就不覆盖，下一轮按新改动再推
                        if std::fs::read(&dest).ok().map(|b| hash(&b)).as_deref() == Some(local.as_str()) {
                            if write_atomic(&dest, m.as_bytes()).is_err() { return (2, 0); }
                        }
                        let _ = set_baseline(root, server, path, &m);
                        return (4, m.len() as u64);
                    }
                }
                target = conflict_path(path, &local);
                base = None;
                is_conflict = true;
            }
            Upload::Conflict(_) => return (0, 0),
            // 网络抖动重试一次
            Upload::Failed if attempt == 0 => {}
            Upload::Failed => return (2, 0),
        }
    }
    (2, 0)
}

/// 本机删掉（或改名走）的已同步文档跟着删远端：远端自上次同步后没动过才删（进远端回收站，可找回）；
/// 远端被别处改过 → 不删，随后的拉取把新版带回来（改动胜过删除）。
/// 返回 (路径, 0=没删/远端有新版 1=已删 2=失败)。
pub(super) async fn push_deletions(client: &reqwest::Client, server: &str, rtoken: &str, root: &Path, gone: Vec<String>) -> Vec<(String, u8)> {
    let mut out = Vec::with_capacity(gone.len());
    for path in gone {
        let Some(base) = baseline(root, server, path.as_str()) else { continue };
        // 先核对远端现内容：旧服务器不认 DELETE 上的 x-base-hash，也不能误删别处的新改动
        let code = match fetch_doc(client, server, rtoken, &path).await {
            Ok(None) => { clear_baseline(root, server, &path); 1 }
            Ok(Some(cur)) if hash(cur.as_bytes()) != base => { clear_baseline(root, server, &path); 0 }
            Ok(Some(_)) => match client.delete(format!("{server}/doc")).query(&[("path", path.as_str())])
                .header("x-litmus-token", rtoken).header("x-base-hash", &base).send().await
            {
                Ok(r) if r.status().is_success() || r.status() == StatusCode::NOT_FOUND => { clear_baseline(root, server, &path); 1 }
                Ok(r) if r.status() == StatusCode::CONFLICT => { clear_baseline(root, server, &path); 0 }
                _ => 2,
            },
            Err(()) => 2,
        };
        out.push((path, code));
    }
    out
}

/// 一次少掉大半（且不止几篇）多半是库没挂上 / 服务器换了空库，不是人删的：这时删除一律不传播。
pub(super) fn mass_loss(gone: usize, synced: usize) -> bool {
    gone > 20 && gone * 2 > synced
}

/// 本机删掉（或改名走）的已同步文档。一次少掉大半 → Err(篇数)，不传播。
pub(super) fn local_gone(root: &Path, server: &str) -> Result<Vec<String>, usize> {
    let synced = synced_paths(root, server);
    let gone: Vec<String> = synced.iter().filter(|p| !root.join(p).exists()).cloned().collect();
    if mass_loss(gone.len(), synced.len()) { return Err(gone.len()); }
    Ok(gone)
}

/// 远端已没有的已同步文档：返回本机没改过、该跟着移进回收站的路径；本机改过的留着
/// （忘掉同步记录，下一轮当新文档推回去，改动胜过删除）。一次少掉大半 → Err(篇数)，什么都不动。
pub(super) fn remote_gone(root: &Path, server: &str, remote_now: &std::collections::HashSet<String>) -> Result<Vec<String>, usize> {
    let synced = synced_paths(root, server);
    let total = synced.len();
    let gone: Vec<String> = synced.into_iter().filter(|p| !remote_now.contains(p)).collect();
    if mass_loss(gone.len(), total) { return Err(gone.len()); }
    let mut out = Vec::new();
    for p in gone {
        let local = std::fs::read(root.join(&p)).ok().map(|b| hash(&b));
        if local.is_some() && local == baseline(root, server, &p) { out.push(p.clone()); }
        clear_baseline(root, server, &p);
    }
    Ok(out)
}

pub(super) fn save_fingerprint(root: &Path, server: &str, path: &str, remote: &str) -> Result<(), String> {
    let p = fingerprint_path(root, server, path);
    if let Some(d) = p.parent() { std::fs::create_dir_all(d).map_err(|e| e.to_string())?; }
    std::fs::write(p, remote).map_err(|e| e.to_string())
}

/// Returns 0=unchanged, 1=downloaded, 3=conflict copy, 4=merged with local edits. Never overwrite local edits.
pub(super) fn store(root: &Path, server: &str, path: &str, source: &str) -> Result<u8, String> {
    if !valid_path(path) { return Err("远端文档路径无效".into()); }
    let dest = root.join(path);
    // Reject symlink ancestors, including an existing file, before creating anything.
    let mut check = PathBuf::from(root);
    for part in Path::new(path).components() {
        check.push(part);
        if std::fs::symlink_metadata(&check).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err("远端文档路径包含符号链接".into());
        }
    }
    let previous = baseline(root, server, path);
    let incoming = hash(source.as_bytes());
    let existing_bytes = match std::fs::read(&dest) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.to_string()),
    };
    let existing = existing_bytes.as_deref().map(hash);
    if existing.as_deref() == Some(&incoming) || previous.as_deref() == Some(&incoming) && existing.is_some() {
        set_baseline(root, server, path, source)?;
        return Ok(0);
    }
    let conflict = existing.is_some() && existing != previous;
    if conflict {
        // 两边都改过：先试三方合并，合得上就写合并版（下一轮推回远端），不留副本
        let local = existing_bytes.as_deref().and_then(|b| std::str::from_utf8(b).ok());
        if let Some(m) = local.zip(base_text(root, server, path)).and_then(|(l, b)| merge3(path, &b, l, source)) {
            write_atomic(&dest, m.as_bytes())?;
            set_baseline(root, server, path, source)?;
            return Ok(4);
        }
    }
    let target = if conflict {
        let stem = dest.file_stem().unwrap().to_string_lossy();
        let ext = dest.extension().unwrap().to_string_lossy();
        dest.with_file_name(format!("{stem}-远端冲突-{}.{}", &incoming[..12], ext))
    } else { dest };
    std::fs::create_dir_all(target.parent().unwrap()).map_err(|e| e.to_string())?;
    // create_new also protects an edited conflict copy on later pulls.
    if conflict {
        use std::io::Write;
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut file) => file.write_all(source.as_bytes()).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err("已有同名冲突副本，请整理后重试".into()),
            Err(e) => return Err(e.to_string()),
        }
    } else { write_atomic(&target, source.as_bytes())?; }
    set_baseline(root, server, path, source)?;
    Ok(if conflict { 3 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::put;
    use tower::ServiceExt;

    async fn request(st: &Arc<AppState>, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let req = axum::http::Request::builder().method(method).uri(path)
            .header("authorization", format!("Bearer {}", st.token))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string())).unwrap();
        let res = router(st.clone()).oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn wait_pull(st: &Arc<AppState>) -> Value {
        for _ in 0..200 {
            let (_, job) = request(st, "GET", "/desktop/pull/status", json!({})).await;
            if job["active"] == false { return job; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("pull did not finish");
    }

    #[tokio::test]
    async fn account_login_refresh_conflict_and_disconnect() {
        let content = Arc::new(Mutex::new("first".to_string()));
        let content2 = content.clone();
        let store: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let store2 = store.clone();
        let put_log: Arc<Mutex<Vec<(String, String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
        let put_log2 = put_log.clone();
        let upstream = Router::new()
            .route("/litmus/auth/login", post(|Json(body): Json<Value>| async move {
                if body["username"] == "alice" && body["password"] == "correct" {
                    Json(json!({"token":"remote-test-token"}))
                } else { Json(json!({"error":"账号或密码错误"})) }
            }))
            .route("/litmus/docs", get(|h: HeaderMap| async move {
                assert_eq!(h["x-litmus-token"], "remote-test-token");
                Json(json!({"docs":["Notes/a.md", "Notes/../../escape.md", "Notes/a.md"]}))
            }))
            .route("/litmus/doc", get(move |Query(q): Query<HashMap<String, String>>| {
                let content = content2.clone();
                let store = store2.clone();
                async move {
                    Json(json!({"source": if q["path"] == "Notes/a.md" { (*content.lock().unwrap()).clone() } else { store.lock().unwrap().get(&q["path"]).cloned().unwrap_or_default() }}))
                }
            }))
            .route("/litmus/doc", put({
                let content_put = content.clone();
                let store_put = store.clone();
                let put_log_put = put_log2.clone();
                move |Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: String| {
                    async move {
                        let base = h.get("x-base-hash").and_then(|v| v.to_str().ok()).map(String::from);
                        let cur = if q["path"] == "Notes/a.md" { content_put.lock().unwrap().clone() } else { store_put.lock().unwrap().get(&q["path"]).cloned().unwrap_or_default() };
                        if let Some(b) = &base {
                            if kernel_core::Cas::hash_hex(cur.as_bytes()) != *b && cur != body {
                                return (StatusCode::CONFLICT, Json(json!({"error":"changed elsewhere","conflict":true})));
                            }
                        }
                        put_log_put.lock().unwrap().push((q["path"].clone(), body.clone(), base));
                        store_put.lock().unwrap().insert(q["path"].clone(), body);
                        (StatusCode::OK, Json(json!({"written":q["path"].clone()})))
                    }
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}/litmus", listener.local_addr().unwrap());
        let upstream_task = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap(); });
        let dir = tempfile::tempdir().unwrap();
        let mut state = Arc::try_unwrap(build_state(Vault::init(dir.path(), "remote-test").unwrap()).unwrap()).ok().unwrap();
        state.desktop = true;
        let st = Arc::new(state);
        let (status, _) = request(&st, "POST", "/desktop/pull", json!({"server":server, "user":"alice", "pass":"wrong"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!st.pull.lock().unwrap().active);
        let (_, account) = request(&st, "GET", "/desktop/account", json!({})).await;
        assert_eq!(account["connected"], false);

        let (status, _) = request(&st, "POST", "/desktop/pull", json!({"server":format!("{server}/field/"), "user":"alice", "pass":"correct"})).await;
        assert_eq!(status, StatusCode::OK);
        let job = wait_pull(&st).await;
        assert_eq!(job["total"], 1);
        assert_eq!(job["pulled"], 1);
        assert!(!dir.path().parent().unwrap().join("escape.md").exists());
        let (_, account) = request(&st, "GET", "/desktop/account", json!({})).await;
        assert_eq!(account["connected"], true);
        assert_eq!(account["server"], server);
        assert_eq!(account["user"], "alice");
        assert!(!account.to_string().contains("remote-test-token"));
        // token 存在独立的 0600 文件里，不进加密凭证库；凭证库文件此时可能根本不存在。
        let token_path = dir.path().join(".litmus/local/remote-token");
        assert!(std::fs::read_to_string(&token_path).unwrap().contains("remote-test-token"));
        if let Ok(secrets) = std::fs::read_to_string(dir.path().join(".litmus/local/secrets.json")) {
            assert!(!secrets.contains("remote-test-token"));
            assert!(!secrets.contains("correct"));
        }

        // A fresh AppState models reopening the app; no password is sent again.
        let mut reopened = Arc::try_unwrap(build_state(Vault::open(dir.path()).unwrap()).unwrap()).ok().unwrap();
        reopened.desktop = true;
        let st = Arc::new(reopened);
        *content.lock().unwrap() = "second".into();
        assert_eq!(request(&st, "POST", "/desktop/pull", json!({})).await.0, StatusCode::OK);
        assert_eq!(wait_pull(&st).await["pulled"], 1);
        assert_eq!(std::fs::read_to_string(dir.path().join("Notes/a.md")).unwrap(), "second");
        std::fs::write(dir.path().join("Notes/a.md"), "local edit").unwrap();
        *content.lock().unwrap() = "third".into();
        assert_eq!(request(&st, "POST", "/desktop/pull", json!({})).await.0, StatusCode::OK);
        assert_eq!(wait_pull(&st).await["conflicts"], 1);
        assert_eq!(std::fs::read_to_string(dir.path().join("Notes/a.md")).unwrap(), "local edit");
        assert_eq!(request(&st, "DELETE", "/desktop/account", json!({})).await.0, StatusCode::OK);
        assert_eq!(request(&st, "GET", "/desktop/account", json!({})).await.1["connected"], false);
        assert!(token(dir.path()).is_none());
        assert_eq!(std::fs::read_to_string(dir.path().join("Notes/a.md")).unwrap(), "local edit");
        upstream_task.abort();
    }

    #[test]
    fn downloads_updates_and_preserves_local_edits() {
        let dir = tempfile::tempdir().unwrap(); let root = dir.path();
        let pull = |source| store(root, "https://example.com/litmus", "Notes/a.md", source).unwrap();
        assert_eq!(pull("one"), 1);
        assert_eq!(pull("one"), 0);
        assert_eq!(pull("two"), 1);
        std::fs::write(root.join("Notes/a.md"), "my edit").unwrap();
        assert_eq!(pull("two"), 0);
        assert_eq!(pull("three"), 3);
        assert_eq!(pull("three"), 0);
        assert_eq!(std::fs::read_to_string(root.join("Notes/a.md")).unwrap(), "my edit");
        let copies: Vec<_> = std::fs::read_dir(root.join("Notes")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(copies.len(), 2);
        assert!(copies.iter().any(|p| std::fs::read_to_string(p).unwrap() == "three"));
    }

    #[test]
    fn fingerprint_marks_synced_files() {
        let dir = tempfile::tempdir().unwrap(); let root = dir.path();
        assert_eq!(store(root, "s", "Notes/a.md", "one").unwrap(), 1);
        assert!(!unchanged(root, "s", "Notes/a.md", "3:123"));
        save_fingerprint(root, "s", "Notes/a.md", "3:123").unwrap();
        assert!(unchanged(root, "s", "Notes/a.md", "3:123"));
        assert!(!unchanged(root, "s", "Notes/a.md", "4:124"));
        assert!(!unchanged(root, "other", "Notes/a.md", "3:123"));
    }

    #[test]
    fn first_pull_and_different_server_preserve_existing_notes() {
        let dir = tempfile::tempdir().unwrap(); let root = dir.path();
        std::fs::create_dir(root.join("Notes")).unwrap();
        std::fs::write(root.join("Notes/a.md"), "local").unwrap();
        assert_eq!(store(root, "server-a", "Notes/a.md", "remote-a").unwrap(), 3);
        assert_eq!(store(root, "server-b", "Notes/a.md", "remote-b").unwrap(), 3);
        assert_eq!(std::fs::read_to_string(root.join("Notes/a.md")).unwrap(), "local");
    }

    #[test]
    fn local_docs_walk_sorted_and_conflict_naming() {
        let dir = tempfile::tempdir().unwrap(); let root = dir.path();
        std::fs::create_dir_all(root.join("Notes/sub")).unwrap();
        std::fs::create_dir_all(root.join("Notes/.hidden")).unwrap();
        std::fs::write(root.join("Notes/x.md"), "x").unwrap();
        std::fs::write(root.join("Notes/sub/y.md"), "y").unwrap();
        std::fs::write(root.join("Notes/.hidden/z.md"), "z").unwrap();
        std::fs::write(root.join("Notes/asset.png"), "png").unwrap();
        std::fs::write(root.join("Outside.md"), "out").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("Outside.md"), root.join("Notes/link.md")).unwrap();
        }
        assert_eq!(local_docs(root), vec!["Notes/sub/y.md", "Notes/x.md"][..]);
        assert_eq!(conflict_path("Notes/a.md", "abcdef1234567890ffff"), "Notes/a-本机冲突-abcdef123456.md");
        assert_eq!(conflict_path("Notes/sub/note.html", "abcdef1234567890ffff"), "Notes/sub/note-本机冲突-abcdef123456.html");
    }

    // 服务器与真实 put_doc 同语义：带 x-base-hash 且远端内容已变 → 409；否则写入。
    async fn push_upstream(
        docs: Arc<Mutex<HashMap<String, String>>>,
        puts: Arc<Mutex<Vec<(String, String, Option<String>)>>>,
    ) -> String {
        let docs2 = docs.clone();
        let upstream = Router::new()
            .route("/litmus/auth/login", post(|Json(_body): Json<Value>| async move {
                Json(json!({"token":"remote-test-token"}))
            }))
            .route("/litmus/docs", get(move |h: HeaderMap| {
                let docs = docs2.clone();
                async move {
                    assert_eq!(h["x-litmus-token"], "remote-test-token");
                    let mut names: Vec<String> = docs.lock().unwrap().keys().cloned().collect();
                    names.sort();
                    Json(json!({"docs": names}))
                }
            }))
            .route("/litmus/doc", get({
                let docs_get = docs.clone();
                move |Query(q): Query<HashMap<String, String>>| {
                    async move {
                        let source = docs_get.lock().unwrap().get(&q["path"]).cloned().unwrap_or_default();
                        Json(json!({"source": source}))
                    }
                }
            }))
            .route("/litmus/doc", put({
                let docs_put = docs.clone();
                let puts_put = puts.clone();
                move |Query(q): Query<HashMap<String, String>>, h: HeaderMap, body: String| {
                    async move {
                        let base = h.get("x-base-hash").and_then(|v| v.to_str().ok()).map(String::from);
                        // 与真实 put_doc 一致：远端文件不存在时跳过 base 检查，直接写入
                        let cur = docs_put.lock().unwrap().get(&q["path"]).cloned();
                        if let (Some(b), Some(cur)) = (&base, &cur) {
                            if kernel_core::Cas::hash_hex(cur.as_bytes()) != *b && *cur != body {
                                return (StatusCode::CONFLICT, Json(json!({"error":"changed elsewhere","conflict":true})));
                            }
                        }
                        puts_put.lock().unwrap().push((q["path"].clone(), body.clone(), base));
                        docs_put.lock().unwrap().insert(q["path"].clone(), body);
                        (StatusCode::OK, Json(json!({"written":q["path"].clone()})))
                    }
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}/litmus", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap(); });
        server
    }

    #[tokio::test]
    async fn push_uploads_local_changes_and_never_overwrites_unseen_remote() {
        let docs: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::from([
            ("Notes/a.md".into(), "server a".into()),
            ("Notes/b.md".into(), "server b".into()),
        ])));
        let puts: Arc<Mutex<Vec<(String, String, Option<String>)>>> = Arc::new(Mutex::new(Vec::new()));
        let server = push_upstream(docs.clone(), puts.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Notes")).unwrap();
        std::fs::write(dir.path().join("Notes/a.md"), "local a").unwrap();
        std::fs::write(dir.path().join("Notes/b.md"), "local b").unwrap();
        std::fs::write(dir.path().join("Notes/new.md"), "brand new").unwrap();
        let mut state = Arc::try_unwrap(build_state(Vault::init(dir.path(), "push-test").unwrap()).unwrap()).ok().unwrap();
        state.desktop = true;
        let st = Arc::new(state);
        assert_eq!(request(&st, "POST", "/desktop/pull", json!({"server":server, "user":"alice", "pass":"x"})).await.0, StatusCode::OK);
        let job = wait_pull(&st).await;
        // a、b 从未拉过而远端已有同名 → 按冲突另传；new.md 远端没有 → 直接上传
        assert_eq!(job["uploaded"], 3, "{job}");
        assert_eq!(job["push_conflicts"], 2, "{job}");
        assert_eq!(job["push_failed"], 0, "{job}");
        {
            let d = docs.lock().unwrap();
            assert_eq!(d["Notes/a.md"], "server a", "远端原文不许被动过");
            assert_eq!(d["Notes/b.md"], "server b", "远端原文不许被动过");
            assert_eq!(d["Notes/new.md"], "brand new");
            assert!(d.keys().any(|k| k.starts_with("Notes/a-本机冲突-") && d[k] == "local a"), "{:?}->{:?}", d.keys(), d);
            assert!(d.keys().any(|k| k.starts_with("Notes/b-本机冲突-") && d[k] == "local b"));
        }
        // 第二轮：a、b 的冲突副本已在本地在拉取时落地（未整理）→ 本机主版本按冲突另传，
        // 远端主文档不被换掉；new.md（远端没动过）→ 本机版本安全上传。
        std::fs::write(dir.path().join("Notes/new.md"), "brand new v2").unwrap();
        assert_eq!(request(&st, "POST", "/desktop/pull", json!({})).await.0, StatusCode::OK);
        let job = wait_pull(&st).await;
        assert_eq!(job["uploaded"], 3, "{job}");
        assert_eq!(job["push_conflicts"], 2, "{job}");
        {
            let d = docs.lock().unwrap();
            assert_eq!(d["Notes/a.md"], "server a", "冲突未整理时远端主文档不许被动过");
            assert_eq!(d["Notes/b.md"], "server b");
            assert_eq!(d["Notes/new.md"], "brand new v2");
            // 「-远端冲突-」是本机产物，永不推到服务器
            assert!(d.keys().all(|k| !k.contains("远端冲突")), "{:?}", d.keys());
            assert!(d.keys().any(|k| k.starts_with("Notes/a-本机冲突-")));
            // 双方版本都在：远端主文档 + 本机版副本在服务器；远端版副本在本机
            assert!(d.values().any(|v| v == "local a"));
            let notes = dir.path().join("Notes");
            assert!(std::fs::read_dir(&notes).unwrap().flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with("a-远端冲突-")
                    && std::fs::read_to_string(e.path()).unwrap() == "server a"), "远端版本必须在本机留着");
        }
        // 第三轮：两边都改 new.md（此前无冲突副本，走 base 检查）→ 远端 409 → 冲突另传；
        // a、b 的冲突副本仍未整理，同样幂等重传
        std::fs::write(dir.path().join("Notes/new.md"), "local edit on new").unwrap();
        docs.lock().unwrap().insert("Notes/new.md".into(), "server edit".into());
        assert_eq!(request(&st, "POST", "/desktop/pull", json!({})).await.0, StatusCode::OK);
        let job = wait_pull(&st).await;
        assert_eq!(job["push_conflicts"], 3, "{job}");
        assert_eq!(docs.lock().unwrap()["Notes/new.md"], "server edit", "两边都改时远端原文不许被覆盖");
        assert!(docs.lock().unwrap().keys().any(|k| k.starts_with("Notes/new-本机冲突-")));
        // 第四轮：冲突未整理前，每次同步仍会幂等地把本机版本另传一份（远端原文始终不动）
        assert_eq!(request(&st, "POST", "/desktop/pull", json!({})).await.0, StatusCode::OK);
        let job = wait_pull(&st).await;
        assert_eq!(job["uploaded"], 3, "{job}");
        assert_eq!(job["push_conflicts"], 3, "{job}");
        assert_eq!(docs.lock().unwrap()["Notes/new.md"], "server edit");
        assert_eq!(docs.lock().unwrap()["Notes/a.md"], "server a");
    }

    #[test]
    fn merge3_joins_disjoint_edits_and_refuses_overlaps() {
        let base = "# T\n\n第一段\n\n第二段\n";
        assert_eq!(merge3("Notes/a.md", base, "# T\n\n第一段【A】\n\n第二段\n", "# T\n\n第一段\n\n第二段【B】\n").as_deref(),
            Some("# T\n\n第一段【A】\n\n第二段【B】\n"));
        assert_eq!(merge3("Notes/a.md", base, "# T\n\n第一段【A】\n\n第二段\n", "# T\n\n第一段【B】\n\n第二段\n"), None);
        assert_eq!(merge3("Notes/a.html", base, "x", "y"), None);
    }

    #[test]
    fn pull_merges_disjoint_local_edits_instead_of_copying() {
        let dir = tempfile::tempdir().unwrap(); let root = dir.path();
        assert_eq!(store(root, "s", "Notes/a.md", "# T\n\n一\n\n二\n").unwrap(), 1);
        std::fs::write(root.join("Notes/a.md"), "# T\n\n一（本机）\n\n二\n").unwrap();
        assert_eq!(store(root, "s", "Notes/a.md", "# T\n\n一\n\n二（远端）\n").unwrap(), 4);
        assert_eq!(std::fs::read_to_string(root.join("Notes/a.md")).unwrap(), "# T\n\n一（本机）\n\n二（远端）\n");
        assert_eq!(std::fs::read_dir(root.join("Notes")).unwrap().count(), 1, "合得上就不留副本");
        assert_eq!(synced_paths(root, "s"), vec!["Notes/a.md".to_string()]);
        assert!(synced_paths(root, "other").is_empty());
    }

    #[test]
    fn deletions_never_propagate_on_mass_loss() {
        assert!(!mass_loss(3, 4));
        assert!(!mass_loss(21, 50));
        assert!(mass_loss(21, 40));
        let dir = tempfile::tempdir().unwrap(); let root = dir.path();
        for i in 0..30 { store(root, "s", &format!("Notes/{i}.md"), "x").unwrap(); }
        // 远端目录一下子空了（换了空库）：一篇都不删
        assert_eq!(remote_gone(root, "s", &Default::default()), Err(30));
        assert_eq!(synced_paths(root, "s").len(), 30);
        // 只少两篇：本机没改过的那篇跟着删，本机改过的留着（改动胜过删除）
        std::fs::write(root.join("Notes/1.md"), "本机改过").unwrap();
        let now: std::collections::HashSet<String> = (2..30).map(|i| format!("Notes/{i}.md")).collect();
        assert_eq!(remote_gone(root, "s", &now), Ok(vec!["Notes/0.md".to_string()]));
        assert_eq!(synced_paths(root, "s").len(), 28);
    }

    /// 真服务器 + 两台桌面设备：新建、修改、并发改不同处、改同一处、删除、改名、删改冲突，全部走真实 HTTP。
    #[tokio::test]
    async fn two_devices_stay_in_sync_through_a_real_server() {
        let sdir = tempfile::tempdir().unwrap();
        let server_st = build_state(Vault::init(sdir.path(), "server").unwrap()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let srv = tokio::spawn({ let r = router(server_st.clone()); async move { axum::serve(listener, r).await.unwrap(); } });
        let device = |name: &str| {
            let d = tempfile::tempdir().unwrap();
            let mut st = Arc::try_unwrap(build_state(Vault::init(d.path(), name).unwrap()).unwrap()).ok().unwrap();
            st.desktop = true;
            (d, Arc::new(st))
        };
        let (adir, a) = device("A");
        let (bdir, b) = device("B");
        async fn sync(st: &Arc<AppState>, login: Value) -> Value {
            let (code, body) = request(st, "POST", "/desktop/pull", login).await;
            assert_eq!(code, StatusCode::OK, "{body}");
            for _ in 0..500 {
                let (_, job) = request(st, "GET", "/desktop/pull/status", json!({})).await;
                if job["active"] == false { return job; }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("sync did not finish");
        }
        let login = json!({"server": server, "user": "admin", "pass": server_st.token});
        let read = |root: &Path, p: &str| std::fs::read_to_string(root.join(p)).ok();
        let names = |root: &Path| { let mut v: Vec<String> = local_docs(root); v.sort(); v };
        let copies = |root: &Path| std::fs::read_dir(root.join("Notes")).unwrap().flatten()
            .filter(|e| e.file_name().to_string_lossy().contains("冲突")).count();

        // 新建：A 写，B 拉到
        std::fs::write(adir.path().join("Notes/n.md"), "# N\n\n第一段\n\n第二段\n").unwrap();
        assert_eq!(sync(&a, login.clone()).await["uploaded"], 1);
        sync(&b, login.clone()).await;
        assert_eq!(read(bdir.path(), "Notes/n.md").as_deref(), Some("# N\n\n第一段\n\n第二段\n"));

        // 修改：B 改，A 跟着变
        std::fs::write(bdir.path().join("Notes/n.md"), "# N\n\n第一段\n\n第二段（B 补）\n").unwrap();
        sync(&b, json!({})).await;
        sync(&a, json!({})).await;
        assert_eq!(read(adir.path(), "Notes/n.md").as_deref(), Some("# N\n\n第一段\n\n第二段（B 补）\n"));

        // 并发改不同段落：自动合并，三处一致，不留副本
        std::fs::write(adir.path().join("Notes/n.md"), "# N\n\n第一段【A 改了】\n\n第二段（B 补）\n").unwrap();
        std::fs::write(bdir.path().join("Notes/n.md"), "# N\n\n第一段\n\n第二段（B 补）【B 又改】\n").unwrap();
        sync(&a, json!({})).await;
        let job = sync(&b, json!({})).await;
        assert_eq!(job["merged"], 1, "{job}");
        sync(&a, json!({})).await;
        let merged = "# N\n\n第一段【A 改了】\n\n第二段（B 补）【B 又改】\n";
        assert_eq!(read(adir.path(), "Notes/n.md").as_deref(), Some(merged));
        assert_eq!(read(bdir.path(), "Notes/n.md").as_deref(), Some(merged));
        assert_eq!(read(sdir.path(), "Notes/n.md").as_deref(), Some(merged));
        assert_eq!(copies(adir.path()) + copies(bdir.path()) + copies(sdir.path()), 0);

        // 改到同一处：合不了，各存副本，谁的都不丢；副本不会每轮重复上传
        std::fs::write(adir.path().join("Notes/n.md"), "# N（A 的标题）\n\n第一段【A 改了】\n\n第二段（B 补）【B 又改】\n").unwrap();
        std::fs::write(bdir.path().join("Notes/n.md"), "# N（B 的标题）\n\n第一段【A 改了】\n\n第二段（B 补）【B 又改】\n").unwrap();
        sync(&a, json!({})).await;
        let job = sync(&b, json!({})).await;
        assert_eq!(job["push_conflicts"], 1, "{job}");
        assert!(copies(bdir.path()) == 1 && copies(sdir.path()) == 1);
        let again = sync(&b, json!({})).await;
        assert_eq!(again["uploaded"], 0, "冲突副本已在服务器上，不再重传：{again}");
        // 人整理掉冲突：B 删掉远端版副本，把主文档定稿
        for e in std::fs::read_dir(bdir.path().join("Notes")).unwrap().flatten() {
            if e.file_name().to_string_lossy().contains("冲突") { std::fs::remove_file(e.path()).unwrap(); }
        }
        sync(&b, json!({})).await;
        sync(&a, json!({})).await;

        // 删除：B 删一篇，服务器和 A 都跟着删（都进回收站）
        std::fs::write(adir.path().join("Notes/tmp.md"), "# 临时\n").unwrap();
        sync(&a, json!({})).await;
        sync(&b, json!({})).await;
        std::fs::remove_file(bdir.path().join("Notes/tmp.md")).unwrap();
        assert_eq!(sync(&b, json!({})).await["deleted"], 1);
        assert!(!sdir.path().join("Notes/tmp.md").exists());
        assert_eq!(sync(&a, json!({})).await["removed"], 1);
        assert!(!adir.path().join("Notes/tmp.md").exists());
        assert!(adir.path().join(".litmus/local/trash/Notes/tmp.md").exists(), "本机跟着删也进回收站");

        // 改名：A 改名，B 只剩新名
        std::fs::rename(adir.path().join("Notes/n.md"), adir.path().join("Notes/renamed.md")).unwrap();
        sync(&a, json!({})).await;
        sync(&b, json!({})).await;
        assert_eq!(names(bdir.path()), names(adir.path()));
        assert!(read(bdir.path(), "Notes/renamed.md").is_some() && read(bdir.path(), "Notes/n.md").is_none());

        // 删改冲突：A 删，B 同时改 → 改动胜过删除，A 拿回 B 的新版
        std::fs::write(bdir.path().join("Notes/renamed.md"), "# 还要留着\n\nB 刚写的\n").unwrap();
        sync(&b, json!({})).await;
        std::fs::remove_file(adir.path().join("Notes/renamed.md")).unwrap();
        let job = sync(&a, json!({})).await;
        assert_eq!(job["deleted"], 0, "{job}");
        assert_eq!(read(adir.path(), "Notes/renamed.md").as_deref(), Some("# 还要留着\n\nB 刚写的\n"));
        assert_eq!(read(sdir.path(), "Notes/renamed.md").as_deref(), Some("# 还要留着\n\nB 刚写的\n"));
        srv.abort();
    }

    #[test]
    fn rejects_traversal_and_symlinks() {
        for p in ["Notes/../../escape.md", "/Notes/a.md", "Notes/../a.md", "Notes/a\\b.md", "Assets/a.md", "Notes/a.png"] {
            assert!(!valid_path(p), "{p}");
        }
        assert!(valid_path("Notes/目录/a.md"));
        #[cfg(unix)] {
            let dir = tempfile::tempdir().unwrap(); let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), dir.path().join("Notes")).unwrap();
            assert!(store(dir.path(), "server", "Notes/a.md", "content").is_err());
            assert!(!outside.path().join("a.md").exists());
        }
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;

    #[test]
    fn token_lives_outside_the_vault_and_survives_a_locked_vault() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".litmus/local")).unwrap();
        assert!(token(d.path()).is_none());
        assert!(remember(d.path(), "https://s", "u", "tok123").unwrap());
        let p = token_path(d.path());
        assert!(p.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(token(d.path()).as_deref(), Some("tok123"));
        assert_eq!(account(d.path())["token_saved"], json!(true));
        // 凭证库锁着（另一台设备的密文）也读得到 token：它不在库里。
        std::fs::write(d.path().join(".litmus/local/secrets.json"), r#"{"v":2,"enc":"aes-256-gcm","kid":"x","nonce":"000000000000000000000000","data":"00"}"#).unwrap();
        assert_eq!(token(d.path()).as_deref(), Some("tok123"));
    }
}

