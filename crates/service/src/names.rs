//! What things are called on the screen.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Photo,
    Video,
    File,
    Text,
}

impl What {
    pub fn of(name: &str) -> Self {
        let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase()).unwrap_or_default();
        match ending.as_str() {
            "jpg" | "jpeg" | "png" | "webp" | "gif" | "heic" | "heif" | "avif" | "jxl" | "bmp" | "dng" => What::Photo,
            "mp4" | "mkv" | "webm" | "mov" | "avi" | "3gp" | "m4v" => What::Video,
            _ => What::File,
        }
    }
}

/// "Beach.mp4", "3 photos", "5 files".
pub fn label(names: &[&str]) -> (String, What) {
    let what = names.first().map_or(What::File, |name| What::of(name));
    let is_same = names.iter().all(|name| What::of(name) == what);
    match names {
        [name] => (name.to_string(), what),
        many => {
            let kind = match what {
                What::Photo if is_same => "photos",
                What::Video if is_same => "videos",
                _ => "files",
            };
            (format!("{} {kind}", many.len()), if is_same { what } else { What::File })
        }
    }
}

/// "840 KB", "31 MB", "1.4 GB".
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{} MB", bytes / 1_000_000),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

#[test]
fn names_for_people() {
    assert_eq!(label(&["Beach.MP4"]), ("Beach.MP4".into(), What::Video));
    assert_eq!(label(&["a.jpg", "b.png"]), ("2 photos".into(), What::Photo));
    assert_eq!(label(&["a.jpg", "b.pdf"]), ("2 files".into(), What::File));
    assert_eq!((size(1), size(31_400_000), size(1_430_000_000)), ("1 KB".into(), "31 MB".into(), "1.4 GB".into()));
}
