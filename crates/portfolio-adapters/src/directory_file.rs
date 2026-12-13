//! Project directory over an exported JSON file (#1718, D146 fixture transport): an array of
//! `{project, repositories}`. Read-only by construction; a missing or unreadable file is an
//! unavailable directory, never an empty one. A live Mill Board transport is a separate decision.
use portfolio_app::project_directory::{DirectoryEntry, DirectoryUnavailable, ProjectDirectory};
use std::path::PathBuf;

pub struct FileDirectory(pub PathBuf);

impl ProjectDirectory for FileDirectory {
    fn entries(&self) -> Result<Vec<DirectoryEntry>, DirectoryUnavailable> {
        let bytes =
            std::fs::read(&self.0).map_err(|e| DirectoryUnavailable(format!("read: {e}")))?;
        serde_json::from_slice(&bytes).map_err(|e| DirectoryUnavailable(format!("parse: {e}")))
    }
}
