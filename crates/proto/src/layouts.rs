//! What Linux calls the keyboard layouts of Windows.

/// A layout by the name and variant that xkb has for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub name: &'static str,
    pub variant: &'static str,
    /// Whether it types a to z. Others need such a layout next to them, or
    /// shortcuts like Ctrl+C would find no C.
    pub latin: bool,
}

/// Windows' number for each, the one its registry has under Keyboard Layouts.
pub const ALL: &[(u32, Layout)] = &[
    (0x0402, other("bg", "")),
    (0x2_0402, other("bg", "phonetic")),
    (0x4_0402, other("bg", "phonetic")),
    (0x0401, other("ara", "")),
    (0x0404, latin("us", "")), // Chinese is typed on US keys
    (0x0804, latin("us", "")),
    (0x0405, latin("cz", "")),
    (0x1_0405, latin("cz", "qwerty")),
    (0x0406, latin("dk", "")),
    (0x0407, latin("de", "")),
    (0x0408, other("gr", "")),
    (0x0409, latin("us", "")),
    (0x1_0409, latin("us", "dvorak")),
    (0x2_0409, latin("us", "intl")),
    (0x3_0409, latin("us", "dvorak-l")),
    (0x4_0409, latin("us", "dvorak-r")),
    (0x6_0409, latin("us", "colemak")),
    (0x040a, latin("es", "")),
    (0x040b, latin("fi", "")),
    (0x040c, latin("fr", "")),
    (0x1_040c, latin("fr", "afnor")),
    (0x2_040c, latin("fr", "bepo")),
    (0x040d, other("il", "")),
    (0x040e, latin("hu", "")),
    (0x040f, latin("is", "")),
    (0x0410, latin("it", "")),
    (0x0411, latin("jp", "")),
    (0x0412, latin("kr", "")),
    (0x0413, latin("nl", "")),
    (0x0414, latin("no", "")),
    (0x0415, latin("pl", "")),
    (0x1_0415, latin("pl", "qwertz")),
    (0x0416, latin("br", "")),
    (0x1_0416, latin("br", "")),
    (0x0418, latin("ro", "")),
    (0x1_0418, latin("ro", "")),
    (0x2_0418, latin("ro", "")),
    (0x0419, other("ru", "")),
    (0x2_0419, other("ru", "phonetic")),
    (0x041a, latin("hr", "")),
    (0x041b, latin("sk", "")),
    (0x1_041b, latin("sk", "qwerty")),
    (0x041c, latin("al", "")),
    (0x041d, latin("se", "")),
    (0x041e, other("th", "")),
    (0x041f, latin("tr", "")),
    (0x1_041f, latin("tr", "f")),
    (0x0422, other("ua", "")),
    (0x2_0422, other("ua", "")),
    (0x0423, other("by", "")),
    (0x0424, latin("si", "")),
    (0x0425, latin("ee", "")),
    (0x0426, latin("lv", "")),
    (0x0427, latin("lt", "")),
    (0x1_0427, latin("lt", "")),
    (0x0429, other("ir", "")),
    (0x042a, latin("vn", "")),
    (0x042b, other("am", "")),
    (0x042c, latin("az", "")),
    (0x042f, other("mk", "")),
    (0x0437, other("ge", "")),
    (0x0438, latin("fo", "")),
    (0x0439, other("in", "")),
    (0x043b, latin("no", "smi")),
    (0x043f, other("kz", "")),
    (0x0440, other("kg", "")),
    (0x0450, other("mn", "")),
    (0x0807, latin("ch", "")),
    (0x0809, latin("gb", "")),
    (0x080a, latin("latam", "")),
    (0x080c, latin("be", "")),
    (0x0813, latin("be", "")),
    (0x0816, latin("pt", "")),
    (0x081a, latin("rs", "latin")),
    (0x0c0c, latin("ca", "fr-legacy")),
    (0x0c1a, other("rs", "")),
    (0x1009, latin("ca", "")),
    (0x1_1009, latin("ca", "multix")),
    (0x100c, latin("ch", "fr")),
    (0x1809, latin("ie", "")),
];

const fn latin(name: &'static str, variant: &'static str) -> Layout {
    Layout {
        name,
        variant,
        latin: true,
    }
}
const fn other(name: &'static str, variant: &'static str) -> Layout {
    Layout {
        name,
        variant,
        latin: false,
    }
}

/// The layout with this number in Windows, if it is known.
pub fn known(windows: u32) -> Option<Layout> {
    ALL.iter().find(|(id, _)| *id == windows).map(|(_, l)| *l)
}

/// The same, or else the usual one of its language, which the lower half
/// names, or else the US one.
pub fn closest(windows: u32) -> Layout {
    known(windows)
        .or_else(|| known(windows & 0xffff))
        .unwrap_or(latin("us", ""))
}

/// The number in the text that Windows has for it, such as 00000409.
pub fn number(text: &[u16]) -> Option<u32> {
    let text = String::from_utf16_lossy(text);
    u32::from_str_radix(text.trim_end_matches('\0'), 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_are_found() {
        assert_eq!(closest(0x0809).name, "gb");
        assert_eq!(closest(0x1_0407).name, "de", "a German one that isn't listed");
        assert_eq!(closest(0xa001_040c).name, "fr", "one that somebody made");
        assert_eq!(closest(0xffff).name, "us");
        assert_eq!(known(0x1_0407), None);
    }

    #[test]
    fn each_is_there_once() {
        let mut ids: Vec<_> = ALL.iter().map(|(id, _)| id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ALL.len());
    }

    #[test]
    fn numbers_are_read() {
        let text: Vec<u16> = "00020409\0".encode_utf16().collect();
        assert_eq!(number(&text), Some(0x2_0409));
        assert_eq!(number(&[0; 9]), None);
    }
}
