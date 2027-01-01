//! Remembers encoders that failed while they ran, so that the next one gets its turn. Kept in
//! files, as some drivers end the whole program when the GPU hangs.

use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

const DAY: Duration = Duration::from_secs(86400);

/// The file about one encoder. It gets a byte for every failure.
pub(crate) fn file(dir: &Path, encoder: &str) -> PathBuf {
    dir.join(format!("encoder-failed-{encoder}"))
}

pub(crate) fn note(file: &Path) {
    let r = std::fs::File::options().create(true).append(true).open(file).and_then(|mut f| f.write_all(b"x"));
    if let Err(e) = r {
        eprintln!("cannot remember that an encoder failed: {e}");
    }
}

/// Whether to leave it alone: for 10 minutes, then an hour, then a day.
pub(crate) fn rests(file: &Path) -> bool {
    let Ok(m) = std::fs::metadata(file) else { return false };
    let Some(ago) = m.modified().ok().and_then(|t| t.elapsed().ok()) else { return false };
    if ago > DAY {
        let _ = std::fs::remove_file(file);
        return false;
    }
    ago < match m.len() {
        0 | 1 => Duration::from_secs(600),
        2 => Duration::from_secs(3600),
        _ => DAY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn it_rests_longer_each_time() {
        let dir = std::env::temp_dir().join(format!("ds-failed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = file(&dir, "vaapi");
        let after = |mins: u64| {
            let at = SystemTime::now() - Duration::from_secs(mins * 60);
            std::fs::File::options().append(true).open(&f).unwrap().set_modified(at).unwrap();
            rests(&f)
        };
        assert!(!rests(&f));
        note(&f);
        assert!(rests(&f) && after(9) && !after(11));
        note(&f);
        assert!(after(50) && !after(70));
        note(&f);
        assert!(after(23 * 60));
        // Long ago: it starts over.
        assert!(!after(25 * 60) && !f.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
