//! Deep links: `app.setAsDefaultProtocolClient(scheme)` and the argv URLs a desktop
//! launch arrives with (`js/src/native.js` turns those into `open-url` events).
//!
//! Linux has no runtime registration API: a scheme is claimed by writing a
//! `.desktop` entry whose `MimeType` lists `x-scheme-handler/<scheme>` and making
//! it the default handler with `xdg-mime default`. That entry's `Exec` launches
//! this host binary (plus the dev bundle, in development) with the URL appended,
//! so a click starts a fresh instance whose sidecar sees the URL in its argv.
//! There is no single-instance machinery to forward it to a running instance.
//!
//! A desktop launch does not inherit the environment the CLI launched the app
//! with, so a dev-mode entry must reproduce that launch itself: when the bundle
//! lives in an app's `.gpuijs/` directory and the CLI is locatable, the entry
//! re-runs `gpuijs dev <app-dir>` under an absolute Bun (which re-bundles,
//! recompiles CSS and re-sets every `GPUIJS_*` variable); otherwise it launches
//! the host directly behind `env` assignments capturing the `GPUIJS_*` values
//! the sidecar reads. Bun is named by absolute path whenever it can be located
//! at registration time, never sought through the desktop session's `PATH`.
//! Entry ids carry a hash of the launch
//! command, so two apps sharing a display name (or one app re-registering with
//! a different launch target) never share — and silently overwrite — an entry.
//!
//! macOS registration/delivery goes through gpui's `register_url_scheme` /
//! `on_open_urls` (see `native::protocol` and `main`); the pure helpers here are
//! platform-independent and tested everywhere.

/// A scheme as handlers register it: lowercase, or `None` when it is not a valid
/// RFC 3986 scheme (`ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`).
pub fn normalized_scheme(scheme: &str) -> Option<String> {
    let scheme = scheme.trim();
    let mut chars = scheme.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

/// The scheme of a URL-looking argument (`myapp://open`, `myapp:open`), if it is
/// one. A bundle path is not one: it starts with `/` or has no `:` before any
/// `/`, and `:` is not a scheme character, so the split fails there.
pub fn url_scheme(arg: &str) -> Option<String> {
    let (scheme, rest) = arg.split_once(':')?;
    if rest.is_empty() {
        return None;
    }
    normalized_scheme(scheme)
}

/// Splits a launch's arguments into the dev bundle (when the first argument is
/// one) and everything to forward to the JS sidecar. A URL first means a
/// packaged app launched by a desktop entry (`Exec=… %u`): no bundle argument,
/// every argument is forwarded.
pub fn split_launch_args(args: &[String]) -> (Option<String>, Vec<String>) {
    match args.first() {
        None => (None, Vec::new()),
        Some(first) if url_scheme(first).is_some() => (None, args.to_vec()),
        Some(first) => (Some(first.clone()), args[1..].to_vec()),
    }
}

/// The `.desktop` file name for an app: its name lowercased to letters, digits,
/// `-` and `.`, or `gpuijs.desktop` when nothing usable remains.
pub fn desktop_id(app_name: &str) -> String {
    let mut id = String::new();
    for c in app_name.chars() {
        let c = if c.is_ascii_alphanumeric() || matches!(c, '-' | '.') {
            c.to_ascii_lowercase()
        } else {
            '-'
        };
        // Collapse runs the substitution creates and keep the name file-safe.
        if c == '-' && (id.is_empty() || id.ends_with('-')) {
            continue;
        }
        id.push(c);
    }
    let id = id.trim_matches(['-', '.']);
    format!("{}.desktop", if id.is_empty() { "gpuijs" } else { id })
}

/// The `.desktop` file name for one launch of an app: the sanitized display
/// name plus a stable hash of the launch key (the canonical launch command).
/// Two apps that share a display name but launch different paths therefore get
/// distinct entries whose schemes cannot merge into one another, while the
/// same app re-registering the same launch target gets the same id and its
/// schemes merge into its own entry as before. The human-readable `Name=`
/// line inside the file is unaffected.
pub fn desktop_entry_id(app_name: &str, launch_key: &str) -> String {
    let base = desktop_id(app_name);
    let stem = base.strip_suffix(".desktop").unwrap_or(&base);
    // FNV-1a, written out: the id must be the same in every build that reads
    // this entry back, which `DefaultHasher` (unspecified across releases)
    // does not promise.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in launch_key.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{stem}-{hash:016x}.desktop")
}

/// One `Exec` token, desktop-entry quoted. `%` is a field code there, so it is
/// doubled first; inside quotes `\ " $ \`` are backslash-escaped.
fn exec_token(token: &str) -> String {
    let token = token.replace('%', "%%");
    let safe = !token.is_empty()
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '+' | '=' | ':' | ',' | '.' | '/' | '-' | '%'));
    if safe {
        return token;
    }
    let mut out = String::from("\"");
    for c in token.chars() {
        if matches!(c, '\\' | '"' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// The `Exec` line launching `executable` with `leading` arguments and the
/// clicked URL (`%u`) last.
pub fn exec_line(executable: &str, leading: &[String]) -> String {
    let mut line = exec_token(executable);
    for arg in leading {
        line.push(' ');
        line.push_str(&exec_token(arg));
    }
    line.push_str(" %u");
    line
}

/// What a desktop entry launches: an executable, its leading arguments, and
/// environment assignments to prefix through `env` — the settings a CLI launch
/// would have put in this process's environment, which a desktop launch does
/// not inherit. With no assignments the `Exec` line is exactly `exec_line`'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub executable: String,
    pub leading: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl LaunchSpec {
    pub fn new(executable: String, leading: Vec<String>) -> Self {
        LaunchSpec { executable, leading, env: Vec::new() }
    }

    /// The canonical string hashed into the entry id: same launch (env,
    /// executable and arguments) hashes the same, any change hashes differently.
    pub fn key(&self) -> String {
        let mut parts: Vec<String> = self.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
        parts.push(self.executable.clone());
        parts.extend(self.leading.iter().cloned());
        parts.join("\u{0}")
    }

    /// The full `Exec` line. `env_bin` runs the assignments when there are any.
    pub fn exec_line(&self, env_bin: &str) -> String {
        if self.env.is_empty() {
            return exec_line(&self.executable, &self.leading);
        }
        let mut line = exec_token(env_bin);
        for (name, value) in &self.env {
            line.push(' ');
            line.push_str(&exec_token(&format!("{name}={value}")));
        }
        line.push(' ');
        line.push_str(&exec_token(&self.executable));
        for arg in &self.leading {
            line.push(' ');
            line.push_str(&exec_token(arg));
        }
        line.push_str(" %u");
        line
    }
}

/// The `GPUIJS_*` variables a direct host launch needs in the sidecar's
/// environment — everything the CLI sets for `dev` (plus `GPUIJS_INDEXEDDB`,
/// which an app may pin) that the host or JS actually reads. Per-launch
/// plumbing the relaunched host sets itself (`GPUIJS_SOCKET`, `GPUIJS_IN`,
/// `GPUIJS_SYNC`, `GPUIJS_EMBEDDED_BUNDLE`) and session-specific pins
/// (`GPUIJS_BENCH_SOCKET`, `GPUIJS_HOST`) are deliberately not captured here.
pub const CAPTURED_ENV_VARS: &[&str] = &[
    "GPUIJS_APP_NAME",
    "GPUIJS_BUN",
    "GPUIJS_BODY_CLASS",
    "GPUIJS_BUNDLE_ID",
    "GPUIJS_CACHE_DIR",
    "GPUIJS_CSS",
    "GPUIJS_DATA_DIR",
    "GPUIJS_INDEXEDDB",
    "GPUIJS_PRODUCTION",
    "GPUIJS_PUBLIC",
    "GPUIJS_WINDOW_SIZE",
    "GPUIJS_PROFILE",
];

/// The variables a CLI-routed relaunch (`gpuijs dev …`, which re-sets the
/// `GPUIJS_*` bundle variables itself) still needs from the original session:
/// which host binary the CLI used, production bundling, and the window size.
pub const CLI_ENV_VARS: &[&str] = &["GPUIJS_HOST", "GPUIJS_PRODUCTION", "GPUIJS_WINDOW_SIZE"];

/// The captured values among `vars` that `get` reports, in list order. Empty
/// values and values containing newlines (which cannot ride an `Exec` line)
/// are skipped, as the JS consumers treat empty as unset.
pub fn captured_env_from(vars: &[&str], get: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    vars.iter()
        .filter_map(|name| {
            let value = get(name).filter(|v| !v.is_empty() && !v.contains(['\n', '\r']))?;
            Some((name.to_string(), value))
        })
        .collect()
}

/// The `CAPTURED_ENV_VARS` present in the current launch (`get` lookups).
pub fn captured_env(get: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    captured_env_from(CAPTURED_ENV_VARS, get)
}

fn upsert_env(env: &mut Vec<(String, String)>, name: &str, value: String) {
    if let Some(pair) = env.iter_mut().find(|(k, _)| k == name) {
        pair.1 = value;
    } else {
        env.push((name.to_string(), value));
    }
}

fn has_env(env: &[(String, String)], name: &str) -> bool {
    env.iter().any(|(k, _)| k == name)
}

/// The app directory of a dev bundle (`<app>/.gpuijs/app.js` → `<app>`), or
/// `None` for a bundle that does not live in a `.gpuijs/` directory.
pub fn dev_appdir(bundle: &str) -> Option<std::path::PathBuf> {
    let dir = std::path::Path::new(bundle).parent()?;
    if !dir.file_name().is_some_and(|n| n == ".gpuijs") {
        return None;
    }
    dir.parent().map(|p| p.to_path_buf())
}

/// Fills in, for a direct host relaunch of a dev bundle, the settings the CLI
/// would have supplied but a host launched without it (or a desktop session)
/// lacks: the app name the JS side reported, an absolute Bun, `public/` beside
/// the app, and the compiled stylesheet beside the bundle when the CLI wrote
/// one. Values already captured from the environment always win.
pub fn synthesized_dev_env(
    bundle: &str,
    app_name: &str,
    env: &mut Vec<(String, String)>,
    css_exists: bool,
    bun: Option<&str>,
) {
    if !has_env(env, "GPUIJS_APP_NAME") && !app_name.is_empty() {
        upsert_env(env, "GPUIJS_APP_NAME", app_name.to_string());
    }
    if !has_env(env, "GPUIJS_BUN")
        && let Some(bun) = bun.filter(|v| !v.is_empty())
    {
        upsert_env(env, "GPUIJS_BUN", bun.to_string());
    }
    if let Some(appdir) = dev_appdir(bundle) {
        if !has_env(env, "GPUIJS_PUBLIC") {
            upsert_env(env, "GPUIJS_PUBLIC", appdir.join("public").to_string_lossy().into_owned());
        }
        if !has_env(env, "GPUIJS_CSS")
            && css_exists
            && let Some(dir) = std::path::Path::new(bundle).parent()
        {
            upsert_env(env, "GPUIJS_CSS", dir.join("app.css").to_string_lossy().into_owned());
        }
    }
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The first `name` that is an executable file in any of `dirs`.
pub fn find_on_path_dirs(name: &str, dirs: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    dirs.iter().map(|d| d.join(name)).find(|p| is_executable_file(p))
}

fn path_dirs(get: &dyn Fn(&str) -> Option<String>) -> Vec<std::path::PathBuf> {
    match get("PATH") {
        Some(path) => path
            .split(':')
            .filter(|d| !d.is_empty())
            .map(std::path::PathBuf::from)
            .collect(),
        // No PATH to consult: the directories a desktop session starts with.
        None => ["/usr/local/bin", "/usr/bin", "/bin"].iter().map(std::path::PathBuf::from).collect(),
    }
}

/// `name` resolved against the `PATH` `get` reports, as a string.
pub fn resolve_on_path(name: &str, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    find_on_path_dirs(name, &path_dirs(get)).map(|p| p.to_string_lossy().into_owned())
}

/// The Bun executable to name absolutely in a regenerated launch: the CLI's
/// `GPUIJS_BUN` (already the absolute `process.execPath` in a CLI launch) when
/// it resolves, else a `bun` found on the registering process's `PATH`. This
/// is what keeps a relaunch working when the desktop session's `PATH` has no
/// Bun at all.
pub fn resolve_bun(get: &dyn Fn(&str) -> Option<String>, cwd: &std::path::Path) -> Option<String> {
    if let Some(value) = get("GPUIJS_BUN").filter(|v| !v.is_empty()) {
        let path = std::path::Path::new(&value);
        if path.is_absolute() && is_executable_file(path) {
            return Some(value);
        }
        if !path.is_absolute() && value.contains('/') {
            let joined = cwd.join(path);
            if is_executable_file(&joined) {
                return Some(joined.to_string_lossy().into_owned());
            }
        }
        if !value.contains('/')
            && let Some(found) = find_on_path_dirs(&value, &path_dirs(get))
        {
            return Some(found.to_string_lossy().into_owned());
        }
    }
    resolve_on_path("bun", get)
}

/// Where the `gpuijs` CLI script lives for a relaunch through it: the path the
/// CLI itself exported as `GPUIJS_CLI` when it launched this host, else the
/// well-known spots beside this host binary (a checkout's `js/bin/`, an npm
/// install's sibling `@gpuijs/core`) or in the app's `node_modules`.
pub fn resolve_cli(
    get: &dyn Fn(&str) -> Option<String>,
    exe: &std::path::Path,
    appdir: Option<&std::path::Path>,
    cwd: &std::path::Path,
) -> Option<std::path::PathBuf> {
    if let Some(value) = get("GPUIJS_CLI").filter(|v| !v.is_empty()) {
        let path = std::path::Path::new(&value);
        let candidate = if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) };
        if is_executable_file(&candidate) || candidate.is_file() {
            return Some(candidate);
        }
    }
    let exe_dir = exe.parent()?;
    let mut candidates = vec![
        exe_dir.join("../../js/bin/gpuijs.js"),
        exe_dir.join("../core/js/bin/gpuijs.js"),
    ];
    if let Some(appdir) = appdir {
        candidates.push(appdir.join("node_modules/@gpuijs/core/js/bin/gpuijs.js"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Makes `path` absolute against `base` when it is relative and carries a `/`
/// (a bundle path from a dev launch); a bare command name is left for `PATH`.
fn absolutize(base: &std::path::Path, path: &str) -> String {
    let p = std::path::Path::new(path);
    if p.is_absolute() || !path.contains('/') {
        path.to_string()
    } else {
        base.join(p).to_string_lossy().into_owned()
    }
}

/// The `.desktop` entry claiming `schemes` (lowercase) for an app. Newlines in
/// the name are flattened so it cannot inject extra keys.
pub fn desktop_file(app_name: &str, schemes: &[String], exec: &str) -> String {
    let name: String = app_name
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    let mime: String = schemes
        .iter()
        .map(|s| format!("x-scheme-handler/{s};"))
        .collect();
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nTerminal=false\nCategories=Utility;\nMimeType={mime}\n"
    )
}

/// The schemes an existing `.desktop` file already claims, from its `MimeType`
/// line, plus `scheme` when new — registering a second scheme must not drop
/// the first.
pub fn merged_schemes(existing: Option<&str>, scheme: &str) -> Vec<String> {
    let mut schemes: Vec<String> = Vec::new();
    if let Some(content) = existing {
        for line in content.lines() {
            if let Some(mime) = line.strip_prefix("MimeType=") {
                for part in mime.split(';') {
                    if let Some(s) = part.strip_prefix("x-scheme-handler/")
                        && let Some(s) = normalized_scheme(s)
                        && !schemes.contains(&s)
                    {
                        schemes.push(s);
                    }
                }
            }
        }
    }
    if let Some(s) = normalized_scheme(scheme)
        && !schemes.contains(&s)
    {
        schemes.push(s);
    }
    schemes
}

/// The `Exec` line an existing `.desktop` file launches, if it has one.
pub fn existing_exec(content: &str) -> Option<String> {
    content
        .lines()
        .find_map(|line| line.strip_prefix("Exec="))
        .map(|exec| exec.trim().to_string())
        .filter(|exec| !exec.is_empty())
}

/// The existing launch command when writing `new_exec` over `existing` would
/// silently change what the schemes it already claims launch with.
pub fn exec_conflict(existing: &str, new_exec: &str) -> Option<String> {
    match existing_exec(existing) {
        Some(old) if old != new_exec => Some(old),
        _ => None,
    }
}

/// Plans one registration against the entry file already on disk (if any):
/// the merged scheme list and the file content to write. Re-registering the
/// same launch target is idempotent — schemes merge as before. A conflicting
/// launch command for the same entry is an error rather than a silent
/// overwrite, so schemes registered earlier keep launching what they claimed.
/// (With launch-hashed entry ids a different launch normally lands in a
/// different file; this guards a hand-edited entry, a hash collision, and any
/// entry left under this id by other means.)
pub fn plan_registration(
    existing: Option<&str>,
    scheme: &str,
    app_name: &str,
    exec: &str,
) -> Result<(Vec<String>, String), String> {
    let scheme = normalized_scheme(scheme).ok_or_else(|| format!("invalid protocol scheme: {scheme:?}"))?;
    if let Some(existing) = existing
        && let Some(old) = exec_conflict(existing, exec)
    {
        return Err(format!(
            "desktop entry already launches {old:?}; refusing to replace it with {exec:?} \
             (remove the existing entry or register the conflicting launch under its own entry)"
        ));
    }
    let schemes = merged_schemes(existing, &scheme);
    Ok((schemes.clone(), desktop_file(app_name, &schemes, exec)))
}

/// Registers `scheme` for this app on Linux: writes (or extends) the app's
/// `.desktop` entry under the user's applications directory, makes it the
/// default `x-scheme-handler/<scheme>` handler with `xdg-mime`, and refreshes
/// the desktop database where that tool exists. `path`/`args` are Electron's
/// optional executable override, launched exactly as given; without them a
/// dev launch re-runs the CLI (`gpuijs dev <app-dir>`) when it is locatable,
/// else launches this host with the dev bundle behind the captured
/// `GPUIJS_*` environment — and a packaged launch (no bundle) launches this
/// host, which sets its own environment. The URL is appended last (`%u`).
///
/// Other platforms are handled by the caller (macOS goes through gpui); this
/// answers an error there rather than writing anything.
pub fn register(scheme: &str, app_name: &str, path: Option<&str>, args: &[&str]) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        register_linux(scheme, app_name, path, args)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (scheme, app_name, path, args);
        Err("protocol registration is not supported on this platform".into())
    }
}

#[cfg(target_os = "linux")]
fn register_linux(scheme: &str, app_name: &str, path: Option<&str>, args: &[&str]) -> Result<(), String> {
    let scheme = normalized_scheme(scheme).ok_or_else(|| format!("invalid protocol scheme: {scheme:?}"))?;

    // What the entry launches. Electron's override is honored exactly (the
    // caller chose a launch target; nothing of this host's is injected).
    // Otherwise a dev bundle re-runs the CLI when it can be located with an
    // absolute Bun — the CLI rebuilds the bundle and stylesheet and re-sets
    // GPUIJS_CSS/PUBLIC/APP_NAME/BODY_CLASS itself, so the relaunch matches a
    // CLI launch even though the desktop session lacks that environment and
    // may lack Bun on its PATH. Without a locatable CLI the host launches the
    // bundle directly behind the captured GPUIJS_* assignments (plus the few
    // the CLI would have synthesized). A packaged launch (no bundle) needs
    // neither: `packaged` in main.rs sets the sidecar's environment itself.
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let get_env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let extra_args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let spec = match path {
        Some(p) => LaunchSpec::new(absolutize(&cwd, p), extra_args),
        None => {
            let exe_path = std::env::current_exe().map_err(|e| format!("locating this app's executable: {e}"))?;
            let exe = exe_path.to_string_lossy().into_owned();
            let argv: Vec<String> = std::env::args().skip(1).collect();
            let bundle = split_launch_args(&argv).0.map(|b| absolutize(&cwd, &b));
            match bundle {
                Some(bundle) => {
                    let appdir = dev_appdir(&bundle);
                    let bun = resolve_bun(&get_env, &cwd);
                    let cli = resolve_cli(&get_env, &exe_path, appdir.as_deref(), &cwd);
                    if let (Some(appdir), Some(cli), Some(bun)) = (&appdir, &cli, &bun) {
                        let mut leading = vec![
                            cli.to_string_lossy().into_owned(),
                            "dev".to_string(),
                            appdir.to_string_lossy().into_owned(),
                            "--".to_string(),
                        ];
                        leading.extend(extra_args);
                        LaunchSpec {
                            executable: bun.clone(),
                            leading,
                            env: captured_env_from(CLI_ENV_VARS, &get_env),
                        }
                    } else {
                        let mut env = captured_env(&get_env);
                        let css_exists = std::path::Path::new(&bundle)
                            .parent()
                            .map(|d| d.join("app.css"))
                            .is_some_and(|p| p.is_file());
                        synthesized_dev_env(&bundle, app_name, &mut env, css_exists, bun.as_deref());
                        let mut leading = vec![bundle];
                        leading.extend(extra_args);
                        LaunchSpec { executable: exe, leading, env }
                    }
                }
                None => LaunchSpec::new(exe, extra_args),
            }
        }
    };
    let env_bin = resolve_on_path("env", &get_env).unwrap_or_else(|| "env".to_string());
    let exec = spec.exec_line(&env_bin);

    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty() && std::path::Path::new(v).is_absolute())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share")))
        .ok_or("neither XDG_DATA_HOME nor HOME is set")?;
    let applications = data_home.join("applications");
    std::fs::create_dir_all(&applications).map_err(|e| format!("creating {}: {e}", applications.display()))?;

    // Keyed by this launch command: another app with the same display name —
    // or this app re-registering from a different path — gets its own entry.
    let id = desktop_entry_id(app_name, &spec.key());
    let file = applications.join(&id);
    let existing = std::fs::read_to_string(&file).ok();
    let (_schemes, content) = plan_registration(existing.as_deref(), &scheme, app_name, &exec)?;
    // Written aside and renamed: a handler lookup mid-write must not see half a file.
    let staging = applications.join(format!(".{id}.staging-{}", std::process::id()));
    std::fs::write(&staging, &content).map_err(|e| format!("writing {}: {e}", staging.display()))?;
    std::fs::rename(&staging, &file).map_err(|e| {
        let _ = std::fs::remove_file(&staging);
        format!("installing {}: {e}", file.display())
    })?;

    let mime = format!("x-scheme-handler/{scheme}");
    let looked_up = std::process::Command::new("xdg-mime")
        .args(["default", &id, &mime])
        .output()
        .map_err(|e| format!("running xdg-mime: {e}"))?;
    if !looked_up.status.success() {
        return Err(format!(
            "xdg-mime default {id} {mime} failed: {}",
            String::from_utf8_lossy(&looked_up.stderr).trim()
        ));
    }
    // Best effort: the entry and mimeapps.list are already in place, and not
    // every system ships update-desktop-database.
    match std::process::Command::new("update-desktop-database")
        .arg(&applications)
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("[gpuijs] update-desktop-database exited with {status}"),
        Err(e) => eprintln!("[gpuijs] update-desktop-database: {e}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes_are_validated_and_lowercased() {
        assert_eq!(normalized_scheme("MyApp"), Some("myapp".into()));
        assert_eq!(normalized_scheme("a+b-c.d9"), Some("a+b-c.d9".into()));
        for bad in ["", "1app", "+app", "my app", "my/app", "my:app", "my_app"] {
            assert_eq!(normalized_scheme(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn url_arguments_are_recognized() {
        assert_eq!(url_scheme("gpuijs-test://open/1"), Some("gpuijs-test".into()));
        assert_eq!(url_scheme("MyApp:open"), Some("myapp".into()));
        // Bundle paths and flags are not URLs: no valid scheme before the `:`.
        for not_url in ["/home/u/app/.gpuijs/app.js", ".gpuijs/app.js", "--flag", "focused:", ""] {
            assert_eq!(url_scheme(not_url), None, "{not_url:?}");
        }
    }

    #[test]
    fn launch_args_split_around_the_bundle() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Dev: bundle first, the clicked URL forwarded after it.
        assert_eq!(
            split_launch_args(&args(&[".gpuijs/app.js", "myapp://x"])),
            (Some(".gpuijs/app.js".into()), args(&["myapp://x"])),
        );
        // Packaged via a desktop entry: the URL is first, and there is no bundle.
        assert_eq!(
            split_launch_args(&args(&["myapp://x"])),
            (None, args(&["myapp://x"])),
        );
        // Plain launches keep working as before.
        assert_eq!(split_launch_args(&args(&[".gpuijs/app.js"])), (Some(".gpuijs/app.js".into()), vec![]));
        assert_eq!(split_launch_args(&[]), (None, vec![]));
    }

    #[test]
    fn desktop_ids_are_file_names() {
        assert_eq!(desktop_id("My App"), "my-app.desktop");
        assert_eq!(desktop_id("com.example.My_App"), "com.example.my-app.desktop");
        assert_eq!(desktop_id("///"), "gpuijs.desktop");
        assert_eq!(desktop_id(""), "gpuijs.desktop");
    }

    #[test]
    fn exec_lines_quote_tokens_and_escape_field_codes() {
        assert_eq!(
            exec_line("/opt/my app/gpuijs", &["/home/u/a b/app.js".into(), "--flag=%s".into()]),
            "\"/opt/my app/gpuijs\" \"/home/u/a b/app.js\" --flag=%%s %u",
        );
        assert_eq!(
            exec_line("/usr/bin/gpuijs", &["\"quoted\"".to_string(), "$HOME".into(), "a`b".into(), "".into()]),
            "/usr/bin/gpuijs \"\\\"quoted\\\"\" \"\\$HOME\" \"a\\`b\" \"\" %u",
        );
        assert_eq!(exec_line("/usr/bin/gpuijs", &[]), "/usr/bin/gpuijs %u");
    }

    #[test]
    fn desktop_files_claim_schemes_and_keep_the_name_on_one_line() {
        let file = desktop_file("Fixture", &["myapp".into()], "/usr/bin/gpuijs %u");
        assert!(file.contains("MimeType=x-scheme-handler/myapp;"), "{file}");
        assert!(file.contains("Exec=/usr/bin/gpuijs %u"), "{file}");
        let injected = desktop_file("Evil\nName=x", &["myapp".into()], "x %u");
        assert_eq!(injected.lines().filter(|l| l.starts_with("Name=")).count(), 1);
    }

    #[test]
    fn a_second_scheme_extends_the_first_rather_than_replacing_it() {
        let existing = desktop_file("Fixture", &["one".into()], "x %u");
        assert_eq!(merged_schemes(Some(&existing), "two"), ["one", "two"]);
        assert_eq!(merged_schemes(Some(&existing), "ONE"), ["one"]);
        assert_eq!(merged_schemes(None, "Two"), ["two"]);
        assert_eq!(merged_schemes(Some(&existing), "bad scheme"), ["one"]);
    }

    #[test]
    fn relative_paths_with_slashes_become_absolute_bare_names_do_not() {
        let base = std::path::Path::new("/home/u/app");
        assert_eq!(absolutize(base, ".gpuijs/app.js"), "/home/u/app/.gpuijs/app.js");
        assert_eq!(absolutize(base, "/abs/app.js"), "/abs/app.js");
        assert_eq!(absolutize(base, "gpuijs"), "gpuijs");
    }

    #[test]
    fn same_name_apps_with_different_launches_get_distinct_entries() {
        // Two apps sharing the display name but launching different paths.
        let one = LaunchSpec::new("/home/a/app/gpuijs".into(), vec!["/home/a/app/.gpuijs/app.js".into()]);
        let two = LaunchSpec::new("/home/b/app/gpuijs".into(), vec!["/home/b/app/.gpuijs/app.js".into()]);
        let id_one = desktop_entry_id("My App", &one.key());
        let id_two = desktop_entry_id("My App", &two.key());
        assert_ne!(id_one, id_two);
        assert!(id_one.starts_with("my-app-") && id_one.ends_with(".desktop"), "{id_one}");
        assert!(id_two.starts_with("my-app-") && id_two.ends_with(".desktop"), "{id_two}");
        // The same app re-registering the same launch is stable (idempotent),
        // and each entry still carries the human-readable name.
        assert_eq!(desktop_entry_id("My App", &one.key()), id_one);
        assert_ne!(desktop_entry_id("My App", &LaunchSpec::new(one.executable.clone(), vec![]).key()), id_one);
        let file = desktop_file("My App", &["myapp".into()], &one.exec_line("env"));
        assert!(file.contains("Name=My App\n"), "{file}");
        assert!(file.contains("Exec=/home/a/app/gpuijs /home/a/app/.gpuijs/app.js %u"), "{file}");
    }

    #[test]
    fn reregistering_the_same_launch_merges_schemes_and_a_conflicting_launch_is_refused() {
        let exec = "/opt/fixture/gpuijs /opt/fixture/.gpuijs/app.js %u";
        let (schemes, content) = plan_registration(None, "one", "Fixture", exec).unwrap();
        assert_eq!(schemes, ["one"]);
        // Same app, same launch target: idempotent, the second scheme merges in.
        let (schemes, merged) = plan_registration(Some(&content), "two", "Fixture", exec).unwrap();
        assert_eq!(schemes, ["one", "two"]);
        assert!(merged.contains("MimeType=x-scheme-handler/one;x-scheme-handler/two;"), "{merged}");
        assert_eq!(plan_registration(Some(&merged), "one", "Fixture", exec).unwrap().0, ["one", "two"]);
        // A different launch command for the same entry must not silently
        // clobber what the earlier schemes launch with.
        let err = plan_registration(Some(&merged), "three", "Fixture", "/opt/other/gpuijs %u").unwrap_err();
        assert!(err.contains("refusing to replace"), "{err}");
        assert!(err.contains("/opt/fixture/gpuijs"), "{err}");
        assert_eq!(exec_conflict(&merged, "/opt/other/gpuijs %u"), Some(exec.into()));
        assert_eq!(exec_conflict(&merged, exec), None);
        assert_eq!(existing_exec(&merged), Some(exec.into()));
        assert!(plan_registration(Some(&merged), "bad scheme", "Fixture", exec).is_err());
    }

    #[test]
    fn captured_env_is_the_cli_settings_the_sidecar_reads_and_nothing_per_launch() {
        let get = |name: &str| -> Option<String> {
            Some(
                match name {
                    "GPUIJS_CSS" => "/app/.gpuijs/app.css",
                    "GPUIJS_PUBLIC" => "/app/public",
                    "GPUIJS_APP_NAME" => "Fixture",
                    "GPUIJS_BUN" => "/home/u/.bun/bin/bun",
                    "GPUIJS_BODY_CLASS" => "dark",
                    "GPUIJS_INDEXEDDB" => "/data/indexeddb.sqlite",
                    "GPUIJS_DATA_DIR" => "",
                    "GPUIJS_SOCKET" => "/tmp/stale.sock",
                    "GPUIJS_IN" => "/tmp/stale.in",
                    "GPUIJS_BENCH_SOCKET" => "/tmp/bench.sock",
                    "GPUIJS_HOST" => "/opt/host",
                    _ => return None,
                }
                .to_string(),
            )
        };
        let env = captured_env(&get);
        assert_eq!(
            env,
            [
                ("GPUIJS_APP_NAME".into(), "Fixture".into()),
                ("GPUIJS_BUN".into(), "/home/u/.bun/bin/bun".into()),
                ("GPUIJS_BODY_CLASS".into(), "dark".into()),
                ("GPUIJS_CSS".into(), "/app/.gpuijs/app.css".into()),
                ("GPUIJS_INDEXEDDB".into(), "/data/indexeddb.sqlite".into()),
                ("GPUIJS_PUBLIC".into(), "/app/public".into()),
            ]
        );
        // The CLI-routed relaunch carries only the session choices the CLI
        // itself does not re-derive.
        assert_eq!(
            captured_env_from(CLI_ENV_VARS, &get),
            [("GPUIJS_HOST".into(), "/opt/host".into())]
        );
        // A value with a newline cannot ride an Exec line and is dropped.
        let newline = |_: &str| Some("a\nb".to_string());
        assert!(captured_env(&newline).is_empty());
    }

    #[test]
    fn synthesized_dev_env_fills_only_what_the_environment_lacks() {
        let bundle = "/home/u/app/.gpuijs/app.js";
        let mut env = vec![("GPUIJS_CSS".into(), "/elsewhere/app.css".into())];
        synthesized_dev_env(bundle, "Fixture", &mut env, true, Some("/home/u/.bun/bin/bun"));
        // Explicit values win; the rest is what `gpuijs dev` would have set.
        assert!(env.contains(&("GPUIJS_CSS".into(), "/elsewhere/app.css".into())), "{env:?}");
        assert!(env.contains(&("GPUIJS_APP_NAME".into(), "Fixture".into())), "{env:?}");
        assert!(env.contains(&("GPUIJS_BUN".into(), "/home/u/.bun/bin/bun".into())), "{env:?}");
        assert!(env.contains(&("GPUIJS_PUBLIC".into(), "/home/u/app/public".into())), "{env:?}");
        // No compiled stylesheet beside the bundle: no GPUIJS_CSS is invented.
        let mut bare = Vec::new();
        synthesized_dev_env(bundle, "Fixture", &mut bare, false, None);
        assert!(!bare.iter().any(|(k, _)| k == "GPUIJS_CSS"), "{bare:?}");
        // A bundle outside a `.gpuijs/` directory has no app dir to derive from.
        assert_eq!(dev_appdir("/home/u/app/bundle.js"), None);
        assert_eq!(dev_appdir(bundle), Some("/home/u/app".into()));
        assert_eq!(dev_appdir("/home/u/app/.gpuijs/sub/app.js"), None);
    }

    #[test]
    fn exec_lines_carry_env_assignments_before_the_executable() {
        let spec = LaunchSpec {
            executable: "/opt/my app/gpuijs".into(),
            leading: vec!["/home/u/a b/app.js".into()],
            env: vec![
                ("GPUIJS_CSS".into(), "/home/u/app/.gpuijs/app.css".into()),
                ("GPUIJS_PUBLIC".into(), "/home/u/my app/public".into()),
                ("GPUIJS_BUN".into(), "/home/u/.bun/bin/bun".into()),
            ],
        };
        assert_eq!(
            spec.exec_line("/usr/bin/env"),
            "/usr/bin/env GPUIJS_CSS=/home/u/app/.gpuijs/app.css \"GPUIJS_PUBLIC=/home/u/my app/public\" \
             GPUIJS_BUN=/home/u/.bun/bin/bun \"/opt/my app/gpuijs\" \"/home/u/a b/app.js\" %u",
        );
        // No assignments: the plain line, as packaged and override launches use.
        assert_eq!(LaunchSpec::new("/usr/bin/gpuijs".into(), vec![]).exec_line("/usr/bin/env"), "/usr/bin/gpuijs %u");
        // A different captured environment is a different launch (keyed entry).
        let other = LaunchSpec { env: vec![("GPUIJS_CSS".into(), "/other/app.css".into())], ..spec.clone() };
        assert_ne!(desktop_entry_id("Fixture", &other.key()), desktop_entry_id("Fixture", &spec.key()));
    }

    #[test]
    fn cli_routed_relaunch_goes_through_gpuijs_dev_with_the_url_last() {
        let spec = LaunchSpec {
            executable: "/home/u/.bun/bin/bun".into(),
            leading: vec![
                "/home/u/repo/js/bin/gpuijs.js".into(),
                "dev".into(),
                "/home/u/app".into(),
                "--".into(),
            ],
            env: vec![("GPUIJS_HOST".into(), "/home/u/repo/target/debug/gpuijs".into())],
        };
        assert_eq!(
            spec.exec_line("/usr/bin/env"),
            "/usr/bin/env GPUIJS_HOST=/home/u/repo/target/debug/gpuijs /home/u/.bun/bin/bun \
             /home/u/repo/js/bin/gpuijs.js dev /home/u/app -- %u",
        );
    }

    #[test]
    fn path_lookup_finds_executables_only() {
        let dir = std::env::temp_dir().join(format!("gpuijs-deeplink-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bun = dir.join("bun");
        std::fs::write(&bun, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bun, std::fs::Permissions::from_mode(0o755)).unwrap();
            let plain = dir.join("plain");
            std::fs::write(&plain, "x").unwrap();
            std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(find_on_path_dirs("plain", &[dir.clone()]), None);
        }
        std::fs::create_dir(dir.join("subdir")).unwrap();
        assert_eq!(find_on_path_dirs("bun", &[dir.clone()]), Some(bun.clone()));
        assert_eq!(find_on_path_dirs("subdir", &[dir.clone()]), None);
        assert_eq!(find_on_path_dirs("missing", &[dir.clone()]), None);
        // GPUIJS_BUN as an absolute path wins over PATH; an unresolvable one
        // falls back to a `bun` on PATH rather than pinning a dead path.
        let get = |name: &str| match name {
            "GPUIJS_BUN" => Some("/nonexistent/bun".to_string()),
            "PATH" => Some(dir.to_string_lossy().into_owned()),
            _ => None,
        };
        assert_eq!(resolve_bun(&get, &dir), Some(bun.to_string_lossy().into_owned()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
