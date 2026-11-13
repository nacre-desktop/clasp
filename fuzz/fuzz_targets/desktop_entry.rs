// SPDX-License-Identifier: GPL-3.0-only
//! Desktop entry parse, localized name, Exec parse and shell quoting.
#![no_main]
use clasp_fuzz::sessions::{localized_name, parse_desktop, parse_exec, shell_quote};
use libfuzzer_sys::fuzz_target;

fn sh_unquote(quoted: &str) -> Option<String> {
    let inner = quoted.strip_prefix('\'')?.strip_suffix('\'')?;
    Some(inner.replace("'\\''", "'"))
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let (locale, entry) = text.split_once('\n').unwrap_or(("C", text));
    let Some(kv) = parse_desktop(entry) else {
        return;
    };
    let name = localized_name(&kv, locale).unwrap_or_default();
    let Some(exec) = kv.get("Exec") else {
        return;
    };
    if let Ok(args) = parse_exec(exec, &name, "/usr/share/wayland-sessions/x.desktop") {
        for arg in args {
            assert!(!arg.contains('\0'));
            let quoted = shell_quote(&arg);
            assert_eq!(sh_unquote(&quoted).as_deref(), Some(arg.as_str()));
        }
    }
});
