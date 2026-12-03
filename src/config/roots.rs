use std::path::{Path, PathBuf};

/// The two directories herdr resolves from the environment at startup.
///
/// Production resolves them once, from the environment, and passes the value
/// down. Anything that reads them through this value instead of calling
/// `config_dir()`/`state_dir()` can be given a private root by a test, which is
/// how the suite stays free of process-global environment mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfigRoots {
    config: PathBuf,
    state: PathBuf,
}

impl ConfigRoots {
    pub(crate) fn new(config: impl Into<PathBuf>, state: impl Into<PathBuf>) -> Self {
        Self {
            config: config.into(),
            state: state.into(),
        }
    }

    /// Resolve the roots from the process environment, exactly once per caller.
    pub(crate) fn from_env() -> Self {
        Self::new(super::config_dir(), super::state_dir())
    }

    /// A private pair of roots under `base`, laid out like the real ones.
    #[cfg(test)]
    pub(crate) fn under(base: &Path) -> Self {
        let app_dir = super::io::app_dir_name();
        Self::new(
            base.join("config").join(app_dir),
            base.join("state").join(app_dir),
        )
    }

    pub(crate) fn config(&self) -> &Path {
        &self.config
    }

    pub(crate) fn state(&self) -> &Path {
        &self.state
    }
}
