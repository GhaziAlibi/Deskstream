//! The icon, and which of its looks tells how things are.

pub use look::icon::{Look, draw};

pub fn look(s: &client::status::State) -> Look {
    match s.open() {
        false => Look::Off,
        true if s.watching.is_empty() => Look::On,
        true => Look::Watched,
    }
}
