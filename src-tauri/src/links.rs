// soun://s/<code> links. There is no installer on Windows, so the scheme is registered on every start (current user only).
// Any site can open such a link, so nothing but an 8 character code is accepted.

pub fn code_in(args: &[String]) -> Option<String> {
    args.iter().find_map(|a| {
        let code = a.strip_prefix("soun://s/")?.trim_end_matches('/');
        (code.len() == 8 && code.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| code.to_string())
    })
}

#[cfg(windows)]
pub fn register() {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = exe.display().to_string();
    let set = |key: &str, name: Option<&str>, value: &str| {
        let key = HSTRING::from(format!("Software\\Classes\\soun{key}"));
        let name = name.map(HSTRING::from);
        let data: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, &key, name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr())), REG_SZ.0,
                Some(data.as_ptr() as *const _), (data.len() * 2) as u32);
        }
    };
    set("", None, "URL:soun");
    set("", Some("URL Protocol"), "");
    set("\\DefaultIcon", None, &format!("\"{exe}\",0"));
    set("\\shell\\open\\command", None, &format!("\"{exe}\" \"%1\""));
}

#[cfg(test)]
mod tests {
    use super::code_in;

    fn one(s: &str) -> Option<String> {
        code_in(&["soun.exe".into(), s.into()])
    }

    #[test]
    fn only_codes_get_through() {
        assert_eq!(one("soun://s/Ab3dEf9h").as_deref(), Some("Ab3dEf9h"));
        assert_eq!(one("soun://s/Ab3dEf9h/").as_deref(), Some("Ab3dEf9h"));
        for bad in ["soun://s/", "soun://s/Ab3dEf9", "soun://s/Ab3d\")+alert", "https://x/s/Ab3dEf9h", "soun://s/../../abc", "--flag"] {
            assert_eq!(one(bad), None, "{bad}");
        }
    }
}
