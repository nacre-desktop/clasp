// SPDX-License-Identifier: GPL-3.0-only
//! Safe discovery and conversion of system Wayland desktop entries for greetd.

use std::{
    fs::{self, OpenOptions},
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

const MAX_ENTRY: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub name: String,
    /// greetd joins this vector and executes it through `/bin/sh -c`; each
    /// element is therefore already individually POSIX-shell quoted.
    pub command: Vec<String>,
    pub env: Vec<String>,
    pub unsupported: Option<String>,
}

/// Discover the root-owned system Wayland sessions. User session directories
/// are intentionally never consulted.
pub fn discover() -> Vec<Session> {
    discover_at(Path::new("/usr/share/wayland-sessions"), &locale_from_env())
}

fn locale_from_env() -> String {
    std::env::var("LC_ALL")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("LC_MESSAGES").ok().filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_else(|| "C".into())
}

fn discover_at(dir: &Path, locale: &str) -> Vec<Session> {
    let Ok(_directory) = open_trusted_directory(dir) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "desktop"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .filter_map(|p| read_entry(&p, locale).ok().flatten())
        .collect()
}

fn open_trusted_directory(path: &Path) -> io::Result<std::fs::File> {
    let mut current = PathBuf::from("/");
    for component in path.components() {
        let std::path::Component::Normal(name) = component else {
            continue;
        };
        current.push(name);
        let metadata = fs::symlink_metadata(&current)?;
        if !metadata.is_dir() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "untrusted session directory",
            ));
        }
        let _ = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&current)?;
    }
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(current)
}

fn read_entry(path: &Path, locale: &str) -> io::Result<Option<Session>> {
    let before = fs::symlink_metadata(path)?;
    if !before.file_type().is_file()
        || before.uid() != 0
        || before.mode() & 0o022 != 0
        || before.len() > MAX_ENTRY
    {
        return Ok(None);
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let after = file.metadata()?;
    if !after.file_type().is_file()
        || after.uid() != 0
        || after.mode() & 0o022 != 0
        || after.ino() != before.ino()
        || after.dev() != before.dev()
        || after.len() > MAX_ENTRY
    {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(after.len() as usize);
    file.take(MAX_ENTRY + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ENTRY {
        return Ok(None);
    }
    let fallback = || {
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let text = match std::str::from_utf8(&bytes) {
        Ok(s) => s,
        Err(_) => return Ok(Some(unsupported(fallback(), "desktop entry is not UTF-8"))),
    };
    let Some(kv) = parse_desktop(text) else {
        return Ok(Some(unsupported(fallback(), "invalid desktop entry")));
    };
    if kv.get("Type").map(String::as_str) != Some("Application") {
        return Ok(None);
    }
    if bool_key(&kv, "Hidden") || bool_key(&kv, "NoDisplay") {
        return Ok(None);
    }
    let name = localized_name(&kv, locale).unwrap_or_else(|| {
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let desktop_names = kv
        .get("DesktopNames")
        .map(|v| parse_string_list(v))
        .unwrap_or_default();
    let env = match desktop_env(&desktop_names) {
        Ok(e) => e,
        Err(reason) => return Ok(Some(unsupported(name, reason))),
    };
    let Some(exec) = kv.get("Exec") else {
        return Ok(Some(unsupported(name, "missing Exec")));
    };
    let args = match parse_exec(exec, &name, &path.to_string_lossy()) {
        Ok(args) => args,
        Err(reason) => return Ok(Some(unsupported(name, reason))),
    };
    if args.is_empty() || args[0].is_empty() {
        return Ok(Some(unsupported(name, "empty Exec command")));
    }
    if let Some(try_exec) = kv.get("TryExec")
        && !executable_available(try_exec)
    {
        return Ok(Some(unsupported(name, "TryExec is unavailable")));
    }
    let command = args.iter().map(|a| shell_quote(a)).collect();
    Ok(Some(Session {
        name,
        command,
        env,
        unsupported: None,
    }))
}

fn unsupported(name: String, reason: &str) -> Session {
    Session {
        name,
        command: Vec::new(),
        env: Vec::new(),
        unsupported: Some(reason.into()),
    }
}

pub fn parse_desktop(text: &str) -> Option<std::collections::HashMap<String, String>> {
    let mut group = false;
    let mut result = std::collections::HashMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            group = line == "[Desktop Entry]";
            continue;
        }
        if !group {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        if key.is_empty()
            || result.contains_key(key)
            || (key == "DesktopNames" && value.contains("\\;"))
        {
            return None;
        }
        result.insert(key.to_string(), unescape_value(value)?);
    }
    Some(result)
}

fn unescape_value(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match it.next()? {
            's' => ' ',
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '\\' => '\\',
            ';' => ';',
            _ => return None,
        });
    }
    Some(out)
}

fn bool_key(kv: &std::collections::HashMap<String, String>, key: &str) -> bool {
    kv.get(key).is_some_and(|v| v == "true")
}

pub fn localized_name(
    kv: &std::collections::HashMap<String, String>,
    locale: &str,
) -> Option<String> {
    let (without_encoding, modifier) = locale
        .split_once('@')
        .map_or((locale, None), |(a, b)| (a, Some(b)));
    let (base, _) = without_encoding
        .split_once('.')
        .map_or((without_encoding, None), |(a, b)| (a, Some(b)));
    let mut candidates = Vec::new();
    if let Some(modifier) = modifier {
        candidates.push(format!("{base}@{modifier}"));
    }
    candidates.push(base.to_string());
    if let Some((language, _)) = base.split_once('_') {
        if let Some(modifier) = modifier {
            candidates.push(format!("{language}@{modifier}"));
        }
        candidates.push(language.to_string());
    }
    candidates.push(String::new());
    candidates
        .into_iter()
        .find_map(|loc| {
            let key = if loc.is_empty() {
                "Name".to_string()
            } else {
                format!("Name[{loc}]")
            };
            kv.get(&key).cloned()
        })
        .filter(|s| !s.is_empty())
}

fn parse_string_list(value: &str) -> Vec<String> {
    value
        .split(';')
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .collect()
}

fn desktop_env(names: &[String]) -> Result<Vec<String>, &'static str> {
    let names = if names.is_empty() {
        String::new()
    } else {
        for n in names {
            if n.is_empty()
                || !n
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err("invalid DesktopNames value");
            }
        }
        names.join(":")
    };
    let session_desktop = names.split(':').next().unwrap_or("");
    Ok(vec![
        "XDG_SESSION_TYPE=wayland".into(),
        format!("XDG_CURRENT_DESKTOP={names}"),
        format!("XDG_SESSION_DESKTOP={session_desktop}"),
    ])
}

fn executable_available(program: &str) -> bool {
    let p = Path::new(program);
    if p.components().count() > 1 {
        return p.is_absolute() && executable(p);
    }
    b"/usr/local/bin:/usr/bin:/bin"
        .split(|b| *b == b':')
        .any(|part| executable(&PathBuf::from(std::ffi::OsStr::from_bytes(part)).join(program)))
}
fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        && std::ffi::CString::new(path.as_os_str().as_bytes())
            .is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) } == 0)
}

/// Parse desktop Exec words (never a shell command) and apply the field-code
/// rules relevant to a login with no files or URLs supplied by the user.
pub fn parse_exec(
    input: &str,
    name: &str,
    desktop_file: &str,
) -> Result<Vec<String>, &'static str> {
    if !input.is_ascii() {
        return Err("Exec is not ASCII");
    }
    if input.contains('\0') || name.contains('\0') || desktop_file.contains('\0') {
        return Err("NUL in Exec expansion");
    }
    let mut words = Vec::<(String, bool)>::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut active = false;
    let mut quoted_arg = false;
    for c in input.chars() {
        if escaped {
            if !matches!(c, '"' | '`' | '$' | '\\') {
                return Err("invalid Exec escape");
            }
            word.push(c);
            escaped = false;
            active = true;
            continue;
        }
        if quoted && c == '\\' {
            escaped = true;
            continue;
        }
        if quoted && matches!(c, '$' | '`') {
            return Err("reserved character must be escaped in quoted Exec argument");
        }
        if c == '"' {
            if !quoted && active {
                return Err("Exec arguments must be quoted as a whole");
            }
            quoted = !quoted;
            quoted_arg = true;
            active = true;
            continue;
        }
        if c == ' ' && !quoted {
            if active {
                words.push((std::mem::take(&mut word), quoted_arg));
                active = false;
            }
            quoted_arg = false;
            continue;
        }
        if !quoted && quoted_arg && active {
            return Err("Exec arguments must be quoted as a whole");
        }
        if !quoted && ("'\\><~|&;$*?#()`\t\n\r".contains(c)) {
            return Err("unquoted reserved character in Exec");
        }
        word.push(c);
        active = true;
    }
    if quoted || escaped {
        return Err("invalid Exec quoting");
    }
    if active {
        words.push((word, quoted_arg));
    }
    let mut out = Vec::new();
    for (arg, was_quoted) in words {
        let mut expanded = String::new();
        let mut chars = arg.chars();
        let mut drop_arg = false;
        while let Some(c) = chars.next() {
            if c != '%' {
                expanded.push(c);
                continue;
            }
            if was_quoted {
                return Err("field codes inside quoted arguments are unsupported");
            }
            let code = chars.next();
            match code {
                Some('%') => expanded.push('%'),
                Some('c') => expanded.push_str(name),
                Some('k') => expanded.push_str(desktop_file),
                Some('f' | 'F' | 'u' | 'U') if arg.len() == 2 => drop_arg = true,
                Some('f' | 'F' | 'u' | 'U') => {
                    return Err("file or URL field code must be a whole argument");
                }
                Some('i') => return Err("%i field code requires an icon expansion"),
                Some(_) => return Err("unsupported Exec field code"),
                None => return Err("incomplete Exec field code"),
            }
        }
        if !drop_arg {
            out.push(expanded);
        }
    }
    Ok(out)
}

pub fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::{
        fs,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn survives_posix_shell(args: &[String]) {
        // greetd joins the command vector with spaces and runs it via `sh -c`.
        let quoted: Vec<_> = args.iter().map(|s| shell_quote(s)).collect();
        let script = format!("printf '%s\\0' {}", quoted.join(" "));
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(script)
            .output()
            .unwrap();
        assert!(output.status.success());
        let mut got: Vec<_> = output
            .stdout
            .split(|b| *b == 0)
            .map(|x| String::from_utf8(x.to_vec()).unwrap())
            .collect();
        got.pop();
        assert_eq!(got, args);
    }

    #[test]
    fn quote_matrix_survives_posix_shell() {
        survives_posix_shell(&[
            "".into(),
            "has space".into(),
            "it's".into(),
            "$HOME".into(),
            "`touch /tmp/clasp-nope`".into(),
            "a;b".into(),
            "line\nbreak".into(),
        ]);
    }

    #[test]
    fn generated_arguments_survive_posix_shell() {
        // 4000 deterministic pseudo-random arguments over shell metacharacters,
        // whitespace, quotes, escapes and non-ASCII (NUL is rejected upstream).
        let alphabet: Vec<char> = "'\"\\$`;&|<>(){}*?#~ \t\n\r!=%^[]:a-Zøé€".chars().collect();
        let mut state = 0x9e37_79b9_u64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as usize
        };
        for _ in 0..20 {
            let batch: Vec<String> = (0..200)
                .map(|_| {
                    let len = next() % 12;
                    (0..len)
                        .map(|_| alphabet[next() % alphabet.len()])
                        .collect()
                })
                .collect();
            survives_posix_shell(&batch);
        }
    }

    #[test]
    fn exec_quotes_and_field_codes() {
        assert_eq!(
            parse_exec("prog \"two words\" \"\" %% %c %k %f", "Nice", "/x.desktop").unwrap(),
            ["prog", "two words", "", "%", "Nice", "/x.desktop"]
        );
        assert!(parse_exec("prog %Z", "x", "/x").is_err());
        assert!(parse_exec("prog \"broken", "x", "/x").is_err());
        assert!(parse_exec("prog a;b", "x", "/x").is_err());
        assert!(parse_exec("prog \"%c\"", "x", "/x").is_err());
        assert_eq!(
            parse_exec("prog \"line\nbreak\"", "x", "/x").unwrap(),
            ["prog", "line\nbreak"]
        );
        assert_eq!(
            parse_exec("prog \"cash\\$dollar\\`tick\"", "x", "/x").unwrap(),
            ["prog", "cash$dollar`tick"]
        );
        assert!(parse_exec("prog \"$HOME\"", "x", "/x").is_err());
        assert!(parse_exec("\"\" arg", "x", "/x").unwrap()[0].is_empty());
        assert!(parse_exec("prog", "bad\0name", "/x").is_err());
        let desktop = r#"[Desktop Entry]
Exec=prog "a\\"b"
"#;
        assert_eq!(
            parse_desktop(desktop).unwrap().get("Exec").unwrap(),
            "prog \"a\\\"b\""
        );
        assert_eq!(
            parse_exec(
                parse_desktop(desktop).unwrap().get("Exec").unwrap(),
                "x",
                "/x"
            )
            .unwrap(),
            ["prog", "a\"b"]
        );
    }

    #[test]
    fn discover_localized_and_unsupported_entries() {
        let root = Path::new("/root").join(format!(
            "clasp-sessions-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.desktop"), "[Desktop Entry]\nType=Application\nName=Default\nName[nb_NO]=Norsk\nName[nb@formal]=Formell\nName[nb_NO@formal]=Presis\nDesktopNames=Nacre;Niri;\nExec=nacre-session --empty \"\"\n").unwrap();
        fs::write(
            root.join("b.desktop"),
            "[Desktop Entry]\nType=Application\nName=Bad\nExec=program %Z\n",
        )
        .unwrap();
        fs::write(
            root.join("c.desktop"),
            "[Desktop Entry]\nType=Application\nName=Hidden\nHidden=true\nExec=program\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(root.join("a.desktop"), root.join("d.desktop")).unwrap();
        fs::write(
            root.join("e.desktop"),
            "[Desktop Entry]\nType=Application\nName=Writable\nExec=program\n",
        )
        .unwrap();
        fs::set_permissions(root.join("e.desktop"), fs::Permissions::from_mode(0o666)).unwrap();
        fs::write(
            root.join("f.desktop"),
            "[Desktop Entry]\nType=Application\nName=No display\nNoDisplay=true\nExec=program\n",
        )
        .unwrap();
        fs::write(root.join("g.desktop"), "[Desktop Entry]\nType=Application\nName=Missing TryExec\nTryExec=/definitely/not/a/real/clasp-test-executable\nExec=program\n").unwrap();
        fs::write(root.join("h.desktop"), "[Desktop Entry]\nType=Application\nName=Bad env\nDesktopNames=Unsafe$;\nExec=program\n").unwrap();
        let found = discover_at(&root, "nb_NO.UTF-8@formal");
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].name, "Presis");
        assert_eq!(
            found[0].env,
            [
                "XDG_SESSION_TYPE=wayland",
                "XDG_CURRENT_DESKTOP=Nacre:Niri",
                "XDG_SESSION_DESKTOP=Nacre"
            ]
        );
        assert_eq!(found[0].command, ["'nacre-session'", "'--empty'", "''"]);
        assert_eq!(
            found[1].unsupported.as_deref(),
            Some("unsupported Exec field code")
        );
        assert_eq!(
            found[2].unsupported.as_deref(),
            Some("TryExec is unavailable")
        );
        assert_eq!(
            found[3].unsupported.as_deref(),
            Some("invalid DesktopNames value")
        );
        fs::remove_dir_all(root).unwrap();
    }
}
