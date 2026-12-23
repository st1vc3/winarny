//! From Windows' keyboard scan codes to Linux's key codes. Both name places
//! on the keyboard, so the layout is the desktop's own business.

/// `extended` is Windows' flag for keys that send an E0 prefix. `None` for
/// keys the desktop has no use for, such as volume, which stay with Windows.
pub fn linux_code(scan: u32, extended: bool) -> Option<u16> {
    let code = match (scan, extended) {
        // Windows reports these two the wrong way round, for old programs.
        (0x45, true) => 69,                        // Num Lock
        (0x45, false) => 119,                      // Pause
        (0x46, true) => 119,                       // Pause, with Ctrl held
        (0x36, true) => 54,                        // right Shift, marked extended by hooks
        (0x01..=0x53, false) => scan,              // the same in both
        (0x54, false) => 99,                       // Print Screen, with Alt held
        (0x56..=0x58, false) => scan,              // the key by left Shift, F11, F12
        (0x64..=0x6e, false) => scan - 0x64 + 183, // F13 to F23
        (0x76, false) => 194,                      // F24
        (0x70, false) => 93,                       // Japanese keys
        (0x73, false) => 89,
        (0x79, false) => 92,
        (0x7b, false) => 94,
        (0x7d, false) => 124,
        (0x1c, true) => 96,                       // keypad Enter
        (0x1d, true) => 97,                       // right Ctrl
        (0x35, true) => 98,                       // keypad /
        (0x37, true) => 99,                       // Print Screen
        (0x38, true) => 100,                      // right Alt
        (0x47..=0x49, true) => scan - 0x47 + 102, // Home, Up, Page Up
        (0x4b, true) => 105,                      // Left
        (0x4d, true) => 106,                      // Right
        (0x4f..=0x53, true) => scan - 0x4f + 107, // End to Delete
        (0x5b..=0x5d, true) => scan - 0x5b + 125, // Windows keys, Menu
        _ => return None,
    };
    Some(code as u16)
}

#[cfg(test)]
mod tests {
    use super::linux_code;

    #[test]
    fn keys_land_where_linux_expects_them() {
        for (scan, extended, code) in [
            (0x01, false, 1),  // Escape
            (0x1e, false, 30), // A
            (0x45, true, 69),  // Num Lock
            (0x36, true, 54),  // right Shift
            (0x47, true, 102), // Home
            (0x47, false, 71), // keypad 7
            (0x53, true, 111), // Delete
            (0x5b, true, 125), // left Windows
            (0x5d, true, 127), // Menu
        ] {
            assert_eq!(linux_code(scan, extended), Some(code), "{scan:#x}");
        }
        // The Ctrl that Windows makes up for AltGr, and volume up.
        assert_eq!(linux_code(0x21d, false), None);
        assert_eq!(linux_code(0x30, true), None);
    }
}
