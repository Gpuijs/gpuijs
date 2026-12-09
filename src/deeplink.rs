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

/// Registers `scheme` for this app on Linux: writes (or extends) the app's
/// `.desktop` entry under the user's applications directory, makes it the
/// default `x-scheme-handler/<scheme>` handler with `xdg-mime`, and refreshes
/// the desktop database where that tool exists. `path`/`args` are Electron's
/// optional executable override; without them the entry launches this host
/// (with the dev bundle, when launched with one) and appends the URL.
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

    // What the entry launches: Electron's override, else this host binary —
    // with the dev bundle as its first argument when we were launched with one,
    // which is what makes a dev-mode registration work at all.
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let (executable, mut leading): (String, Vec<String>) = match path {
        Some(p) => (absolutize(&cwd, p), Vec::new()),
        None => {
            let exe = std::env::current_exe()
                .map_err(|e| format!("locating this app's executable: {e}"))?
                .to_string_lossy()
                .into_owned();
            let argv: Vec<String> = std::env::args().skip(1).collect();
            let leading = split_launch_args(&argv)
                .0
                .map(|bundle| absolutize(&cwd, &bundle))
                .into_iter()
                .collect();
            (exe, leading)
        }
    };
    leading.extend(args.iter().map(|a| a.to_string()));

    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty() && std::path::Path::new(v).is_absolute())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share")))
        .ok_or("neither XDG_DATA_HOME nor HOME is set")?;
    let applications = data_home.join("applications");
    std::fs::create_dir_all(&applications).map_err(|e| format!("creating {}: {e}", applications.display()))?;

    let id = desktop_id(app_name);
    let file = applications.join(&id);
    let existing = std::fs::read_to_string(&file).ok();
    let schemes = merged_schemes(existing.as_deref(), &scheme);
    let content = desktop_file(app_name, &schemes, &exec_line(&executable, &leading));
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
}
