//! Keys and the mouse, as the machine wants them. See `Input` in the wire crate.

use sdl3_sys::everything::*;

/// Linux evdev code of a key, by its place on the keyboard.
pub fn code(k: SDL_Scancode) -> Option<u16> {
    // USB order, from 4 (A) to 101 (menu), and from 224 (left Ctrl). 0: there is none.
    const FROM_4: [u16; 98] = [
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44, // A to Z
        2, 3, 4, 5, 6, 7, 8, 9, 10, 11, // 1 to 0
        28, 1, 14, 15, 57, 12, 13, 26, 27, 43, 43, 39, 40, 41, 51, 52, 53, 58, // Enter to Caps Lock
        59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88, // F1 to F12
        99, 70, 119, 110, 102, 104, 111, 107, 109, 106, 105, 108, 103, // Print Screen to Up
        69, 98, 55, 74, 78, 96, 79, 80, 81, 75, 76, 77, 71, 72, 73, 82, 83, // the number pad
        86, 127, // the key next to left Shift, menu
    ];
    const FROM_224: [u16; 8] = [29, 42, 56, 125, 97, 54, 100, 126];
    let k = k.0;
    let c = match k {
        4..=101 => FROM_4[k as usize - 4],
        103 => 117, // = on the number pad
        127 => 113, // mute
        128 => 115, // louder
        129 => 114, // quieter
        133 => 121, // , on the number pad
        135 => 89,  // Ro
        136 => 93,  // Kana
        137 => 124, // Yen
        138 => 92,  // Henkan
        139 => 94,  // Muhenkan
        224..=231 => FROM_224[k as usize - 224],
        _ => 0,
    };
    (c != 0).then_some(c)
}

pub fn key(code: u16, down: bool, repeat: bool) -> Vec<u8> {
    let c = code.to_be_bytes();
    vec![5, c[0], c[1], if !down { 0 } else if repeat { 2 } else { 1 }]
}

fn pair(tag: u8, a: [u8; 2], b: [u8; 2]) -> Vec<u8> {
    vec![tag, a[0], a[1], b[0], b[1]]
}

pub fn moved((x, y): (u16, u16)) -> Vec<u8> {
    pair(1, x.to_be_bytes(), y.to_be_bytes())
}

pub fn moved_by(dx: i16, dy: i16) -> Vec<u8> {
    pair(2, dx.to_be_bytes(), dy.to_be_bytes())
}

/// `at`: where, unless the mouse is captured.
pub fn button(which: u8, down: bool, at: Option<(u16, u16)>) -> Vec<u8> {
    let mut b = vec![3, which, down as u8];
    if let Some((x, y)) = at {
        b.extend(x.to_be_bytes());
        b.extend(y.to_be_bytes());
    }
    b
}

pub fn wheel(dx: i16, dy: i16) -> Vec<u8> {
    pair(4, dx.to_be_bytes(), dy.to_be_bytes())
}

pub const RELEASE_ALL: &[u8] = &[6];

/// SDL counts left, middle, right, back, forward from 1; browsers in the same order from 0.
pub fn which(sdl: u8) -> Option<u8> {
    (1..=5).contains(&sdl).then(|| sdl - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::msg::Input;

    #[test]
    fn keys_by_their_place() {
        for (k, c) in [
            (SDL_SCANCODE_A, 30), (SDL_SCANCODE_Z, 44), (SDL_SCANCODE_1, 2), (SDL_SCANCODE_0, 11), (SDL_SCANCODE_RETURN, 28),
            (SDL_SCANCODE_ESCAPE, 1), (SDL_SCANCODE_SPACE, 57), (SDL_SCANCODE_GRAVE, 41), (SDL_SCANCODE_CAPSLOCK, 58),
            (SDL_SCANCODE_F1, 59), (SDL_SCANCODE_F11, 87), (SDL_SCANCODE_F12, 88), (SDL_SCANCODE_PRINTSCREEN, 99),
            (SDL_SCANCODE_PAUSE, 119), (SDL_SCANCODE_DELETE, 111), (SDL_SCANCODE_UP, 103), (SDL_SCANCODE_RIGHT, 106),
            (SDL_SCANCODE_NUMLOCKCLEAR, 69), (SDL_SCANCODE_KP_ENTER, 96), (SDL_SCANCODE_KP_1, 79), (SDL_SCANCODE_KP_0, 82),
            (SDL_SCANCODE_KP_PERIOD, 83), (SDL_SCANCODE_NONUSBACKSLASH, 86), (SDL_SCANCODE_APPLICATION, 127),
            (SDL_SCANCODE_LCTRL, 29), (SDL_SCANCODE_LGUI, 125), (SDL_SCANCODE_RALT, 100), (SDL_SCANCODE_RGUI, 126),
            (SDL_SCANCODE_VOLUMEUP, 115), (SDL_SCANCODE_MUTE, 113), (SDL_SCANCODE_INTERNATIONAL1, 89),
        ] {
            assert_eq!(code(k), Some(c), "{}", k.0);
        }
        assert!(code(SDL_SCANCODE_UNKNOWN).is_none() && code(SDL_SCANCODE_F24).is_none());
    }

    #[test]
    fn the_machine_understands_them() {
        assert!(matches!(Input::parse(&key(30, true, true)), Some(Input::Key { code: 30, down: true, repeat: true })));
        assert!(matches!(Input::parse(&key(300, false, false)), Some(Input::Key { code: 300, down: false, repeat: false })));
        assert!(matches!(Input::parse(&moved((1, 65535))), Some(Input::Move { x: 1, y: 65535 })));
        assert!(matches!(Input::parse(&moved_by(-2, 300)), Some(Input::Relative { dx: -2, dy: 300 })));
        assert!(matches!(Input::parse(&button(2, true, Some((7, 8)))), Some(Input::Button { button: 2, down: true, pos: Some((7, 8)) })));
        assert!(matches!(Input::parse(&button(1, false, None)), Some(Input::Button { button: 1, down: false, pos: None })));
        assert!(matches!(Input::parse(&wheel(0, -120)), Some(Input::Wheel { dx: 0, dy: -120 })));
        assert!(matches!(Input::parse(RELEASE_ALL), Some(Input::ReleaseAll)));
    }
}
