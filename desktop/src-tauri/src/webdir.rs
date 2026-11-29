//! Where the window's web UI comes from. A release build serves the copy of
//! web/ embedded at compile time. "autosetup debug" serves web/ from the
//! checkout it was built from, read from disk on every request, so UI edits
//! show without a rebuild; files missing there fall back to the embedded copy.
//! `stamp` changes whenever a file under web/ does: the UI polls it through
//! /api/state and reloads itself.

#[cfg(feature = "debug-build")]
mod disk {
    use std::borrow::Cow;
    use std::path::{Path, PathBuf};
    use std::time::UNIX_EPOCH;

    use tauri::utils::assets::{AssetKey, AssetsIter, CspHash};
    use tauri::{Assets, Wry};

    pub fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("web")
    }

    pub struct DiskAssets {
        pub root: PathBuf,
        pub embedded: Box<dyn Assets<Wry>>,
    }

    // Holds the context's asset slot for the moment the embedded assets are moved into DiskAssets.
    pub struct Nothing;

    impl Assets<Wry> for Nothing {
        fn get(&self, _: &AssetKey) -> Option<Cow<'_, [u8]>> {
            None
        }
        fn iter(&self) -> Box<AssetsIter<'_>> {
            Box::new(std::iter::empty())
        }
        fn csp_hashes(&self, _: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
            Box::new(std::iter::empty())
        }
    }

    impl Assets<Wry> for DiskAssets {
        fn get(&self, key: &AssetKey) -> Option<Cow<'_, [u8]>> {
            let rel = key.as_ref().trim_start_matches('/');
            match std::fs::read(self.root.join(rel)) {
                Ok(bytes) => Some(Cow::Owned(bytes)),
                Err(_) => self.embedded.get(key),
            }
        }

        fn iter(&self) -> Box<AssetsIter<'_>> {
            self.embedded.iter()
        }

        // The app sets no CSP, so no hashes are needed.
        fn csp_hashes(&self, _: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
            Box::new(std::iter::empty())
        }
    }

    // Newest modification time under `dir`, in milliseconds.
    fn newest(dir: &Path) -> u128 {
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| {
            let p = e.path();
            if p.is_dir() {
                newest(&p)
            } else {
                e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis())
            }
        }).max().unwrap_or(0)
    }

    pub fn stamp() -> String {
        format!("disk {}", newest(&root()))
    }
}

/// Swaps the embedded web/ for the checkout's in a debug build; a release build is left as it is.
pub fn use_checkout(ctx: &mut tauri::Context<tauri::Wry>) {
    #[cfg(feature = "debug-build")]
    {
        let root = disk::root();
        if root.join("index.html").is_file() {
            let embedded = ctx.set_assets(Box::new(disk::Nothing));
            ctx.set_assets(Box::new(disk::DiskAssets { root, embedded }));
        }
    }
    #[cfg(not(feature = "debug-build"))]
    let _ = ctx;
}

/// What the UI compares between polls to know it should reload.
pub fn stamp() -> String {
    #[cfg(feature = "debug-build")]
    return disk::stamp();
    #[cfg(not(feature = "debug-build"))]
    "tauri".to_string()
}
