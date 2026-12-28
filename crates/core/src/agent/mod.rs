//! What the app does with a complaint. ARCHITECTURE "Agent" describes the whole. Everything here is pure:
//! `mend-win` runs the checks and the engine, the window shows the end.

/// Declares things that have a fixed name and a description for the model.
macro_rules! named {
    ($(#[$doc:meta])* $name:ident { $($variant:ident $id:literal $about:literal,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $(#[serde(rename = $id)] $variant,)*
        }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant,)*];

            pub fn id(self) -> &'static str {
                match self {
                    $(Self::$variant => $id,)*
                }
            }

            /// For the model. The window has its own words.
            pub fn about(self) -> &'static str {
                match self {
                    $(Self::$variant => $about,)*
                }
            }

            pub fn find(id: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|one| one.id() == id)
            }
        }
    };
}

pub mod gpu;
pub mod look;
pub mod model;
pub mod offer;
pub mod prompt;
pub mod route;
pub mod session;

/// At most `most` characters on one line. What is cut ends in "…".
fn short(text: &str, most: usize) -> String {
    let mut words = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty());
    let mut line = words.next().unwrap_or_default().to_owned();
    for word in words {
        line.push(' ');
        line.push_str(word);
    }
    match line.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}
