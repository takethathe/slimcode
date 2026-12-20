//! Frontend-facing session catalog (ADR-0039 D4).
//!
//! A thin façade over the project-scoped [`SessionStore`]: list / snapshot /
//! title / resume / delete, all through the same store the SDK's own
//! [`AgentSession`] persists into. There is no second DTO — rows are the
//! app layer's [`SessionSummary`], and a snapshot is the same [`Session`]
//! value the session object holds. Frontends (the TUI picker and the GUI
//! sidebar) use this instead of opening session files themselves.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use slimcode_app::Session;
use slimcode_app::context_files::resolve_project_home;
use slimcode_app::session::SessionStore;

use crate::{AgentSession, AgentSessionOptions, create_agent_session};

pub use slimcode_app::session::{
    LoadOutcome, SessionSummary, format_minute, infer_title, new_session_id, now_rfc3339,
    project_key, unix_secs,
};

/// The session catalog for one project, rooted at a slimcode home.
///
/// `new` derives the same project home / key as [`crate::create_agent_session`],
/// so a session created by the SDK is immediately visible here. Building a
/// catalog never writes: a session appears only once its first assistant
/// message creates the log (ADR-0009 D5).
pub struct SessionCatalog {
    home: PathBuf,
    cwd: PathBuf,
    store: SessionStore,
}

impl SessionCatalog {
    /// Build a catalog for `home` (the slimcode home) and `cwd` (a directory
    /// inside the project). The project-scoped store is the same one the SDK
    /// builds from those paths.
    pub fn new(home: &Path, cwd: &Path) -> Self {
        let user_home = std::env::var_os("HOME").map(PathBuf::from);
        let project_home = resolve_project_home(cwd, user_home.as_deref());
        let store = SessionStore::new(
            home.join("sessions"),
            project_key(&project_home),
            project_home,
        );
        Self {
            home: home.to_path_buf(),
            cwd: cwd.to_path_buf(),
            store,
        }
    }

    /// Build a catalog around an already-configured store, e.g. one whose
    /// quota was pinned by the host's config resolution. `home` / `cwd` are
    /// what [`Self::resume`] pins into the resumed session's options.
    pub fn from_store(store: SessionStore, home: &Path, cwd: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            cwd: cwd.to_path_buf(),
            store,
        }
    }

    /// The underlying store, for hosts that need a store-level operation the
    /// catalog does not wrap (still the SDK's re-export, not a new type).
    pub fn store(&self) -> &SessionStore {
        &self.store
    }

    /// The project's sessions, newest first, as the store's own metadata rows.
    pub fn list(&self) -> Result<Vec<SessionSummary>, String> {
        self.store.entries()
    }

    /// Load one session's whole history and title. Lenient replay (skipped /
    /// repaired records) is available through [`Self::store`] via
    /// [`SessionStore::load`] when a host needs those counts.
    pub fn snapshot(&self, id: &str) -> Result<Session, String> {
        Ok(self.store.load(id)?.session)
    }

    /// The persisted title of one session, if it has one.
    pub fn title(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.snapshot(id)?.title)
    }

    /// Remove one session's log. The id is validated by the store first, so a
    /// malformed id can never escape the project directory. A missing log is
    /// a no-op; deleting the current session is a frontend concern (it owns
    /// the live [`AgentSession`] and disposes / replaces it).
    pub fn delete(&self, id: &str) -> Result<(), String> {
        let path = self.store.session_path(id)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Resume one session by id through the public SDK factory. The catalog's
    /// home / cwd are pinned only when the options left them unset; every
    /// other option (provider, tools, hooks, settings) stays the caller's.
    pub fn resume(
        &self,
        mut options: AgentSessionOptions,
        id: &str,
    ) -> Result<AgentSession, String> {
        if options.home.is_none() {
            options.home = Some(self.home.clone());
        }
        if options.cwd.is_none() {
            options.cwd = Some(self.cwd.clone());
        }
        create_agent_session(options.with_session_id(id))
    }
}
