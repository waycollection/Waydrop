//! Waydrop's icons, in the text color they're given.

macro_rules! icon {
    ($name:ident, $body:literal) => {
        pub const $name: &[u8] = concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#000" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">"##,
            $body,
            "</svg>"
        )
        .as_bytes();
    };
}

icon!(DESKTOP, r#"<rect x="3" y="4.5" width="18" height="12" rx="2.5"/><path d="M9 20h6M12 16.5V20"/>"#);
icon!(LAPTOP, r#"<rect x="5" y="5" width="14" height="10" rx="2"/><path d="M2.5 19h19"/>"#);
icon!(PHONE, r#"<rect x="7" y="2.5" width="10" height="19" rx="3"/><path d="M11 18.5h2"/>"#);
icon!(PHOTO, r#"<rect x="3" y="4.5" width="18" height="15" rx="3.5"/><circle cx="8.5" cy="9.5" r="1.6"/><path d="m4 17 5-4.5 3.5 3 3-2.5 4.5 4"/>"#);
icon!(VIDEO, r#"<rect x="3" y="5" width="18" height="14" rx="3.5"/><path d="m10.5 9.5 4 2.500-4 2.500Z"/>"#);
icon!(FILE, r#"<path d="M7.500 3h6L19 8.500v10a2.500 2.500 0 0 1-2.500 2.500h-9A2.500 2.500 0 0 1 5 18.500v-13A2.500 2.500 0 0 1 7.500 3Z"/><path d="M13.500 3v5.500H19"/>"#);
icon!(CLIPBOARD, r#"<rect x="5" y="4.500" width="14" height="16.500" rx="3"/><path d="M9 4.500a1.500 1.500 0 0 1 1.500-1.500h3A1.500 1.500 0 0 1 15 4.500v1.500H9ZM9 11.500h6M9 15.500h4"/>"#);
icon!(CLOSE, r#"<path d="m7 7 10 10M17 7 7 17"/>"#);
icon!(NEXT, r#"<path d="m9.500 6 6 6-6 6"/>"#);
icon!(PLUS, r#"<path d="M12 5v14M5 12h14"/>"#);
