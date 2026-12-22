//! The system's own fonts, rather than one that comes with the app.

use waykit::{Font, FontFallbacks, font};

/// The family for the window's text: SF Pro Text, Apple's font for text up to 19 points.
pub const TEXT: &str = "SF Pro Text";
/// SF Pro Display, for text of 20 points and up, as Apple uses it.
pub const DISPLAY: &str = "SF Pro Display";
/// For Arabic, which SF Pro doesn't have.
pub const ARABIC: &str = "Noto Sans Arabic";

/// The window's font: SF Pro Text, then Noto Sans Arabic for Arabic, then the system's
/// fallbacks for anything else.
pub fn ui() -> Font {
    Font {
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            ARABIC.to_string(),
            DISPLAY.to_string(),
        ])),
        ..font(TEXT)
    }
}
