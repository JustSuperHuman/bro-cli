//! The services of a workspace that is on another computer (`crate::app::far`).
//!
//! It stands on the demo's footing: every service that reads or changes this computer is off, so nothing about the
//! other computer's sessions touches the files, logins or folders here. What is the window's own (settings, accounts,
//! the switcher's list) is this computer's: [`Services::home`].

use super::Services;
use super::visit::Place;
use crate::pane::Event;
use crate::panes::far::{Computer, leaf};
use bro_core::projects::ProjectKey;
use parking_lot::RwLock;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// What the keys of another computer's projects start with.
pub(crate) const KEY: &str = "away:";

pub(super) struct Away {
    home: Services,
    place: Place,
    /// Once it has answered.
    computer: RwLock<Option<Arc<Computer>>>,
    projects: RwLock<Vec<ProjectKey>>,
}

/// Whether `path` is `root` or in it, as the computer they're both on writes them (which may not be how this one does).
fn holds(root: &Path, path: &Path) -> bool {
    let plain = |p: &Path| p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    let (root, path) = (plain(root), plain(path));
    path.strip_prefix(root.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `path`, as a project of its own on the computer it's on.
fn alone(place: &Place, path: &Path) -> ProjectKey {
    let whole = path.to_string_lossy();
    ProjectKey { key: format!("{KEY}{}:{whole}", place.id), name: leaf(&whole).to_string(), root: path.to_path_buf() }
}

impl Services {
    pub fn away(home: &Services, place: Place, tx: Sender<Event>) -> Services {
        let home = home.home().clone();
        let state = Services::empty_state(home.settings());
        Services::build(state, tx, true, false, Some(Away { home, place, computer: RwLock::default(), projects: RwLock::default() }))
    }

    /// This is a workspace on another computer.
    pub fn is_away(&self) -> bool {
        self.inner.away.is_some()
    }

    /// The services of the computer this Bro runs on.
    pub fn home(&self) -> &Services {
        self.inner.away.as_ref().map_or(self, |a| &a.home)
    }

    /// The other computer, once it has answered.
    pub fn computer(&self) -> Option<Arc<Computer>> {
        self.inner.away.as_ref()?.computer.read().clone()
    }

    pub(crate) fn set_computer(&self, computer: Option<Arc<Computer>>) {
        if let Some(a) = &self.inner.away {
            *a.computer.write() = computer;
        }
    }

    pub(crate) fn set_far_projects(&self, projects: Vec<ProjectKey>) {
        if let Some(a) = &self.inner.away {
            *a.projects.write() = projects;
        }
    }

    /// The project a folder on the other computer belongs to: the innermost of the ones it lists.
    pub(super) fn far_project_for(&self, cwd: &Path) -> Option<ProjectKey> {
        let a = self.inner.away.as_ref()?;
        let listed = a.projects.read().iter().filter(|p| holds(&p.root, cwd)).max_by_key(|p| p.root.as_os_str().len()).cloned();
        Some(listed.unwrap_or_else(|| alone(&a.place, cwd)))
    }

    /// A project the other computer lists.
    pub(crate) fn far_project(&self, id: &str, name: &str, root: PathBuf) -> Option<ProjectKey> {
        let a = self.inner.away.as_ref()?;
        Some(ProjectKey { key: format!("{KEY}{}:{id}", a.place.id), name: name.to_string(), root })
    }

    /// The window's settings changed: this workspace follows.
    pub(crate) fn follow_home(&self) {
        if self.is_away() {
            let now = self.home().settings();
            self.inner.state.write().settings = now;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn place(id: &str, name: &str) -> Place {
        Place { account: "org".into(), account_name: "Studio".into(), id: id.into(), name: name.into(), system: "Windows".into(), here: false, blocked: None }
    }

    fn away() -> Services {
        let home = Services::offline(super::super::fallback_settings(), std::sync::mpsc::channel().0);
        Services::away(&home, place("desk", "Front desk"), std::sync::mpsc::channel().0)
    }

    #[test]
    fn a_folder_there_belongs_to_the_innermost_project_its_computer_lists() {
        let svc = away();
        let listed = |id: &str, root: &str| svc.far_project(id, id, PathBuf::from(root)).unwrap();
        svc.set_far_projects(vec![listed("work", r"C:\work"), listed("site", r"C:\work\site")]);
        assert_eq!(svc.project_for(Path::new(r"c:\work\site\src")).name, "site");
        assert_eq!(svc.project_for(Path::new(r"C:\work\siteplan")).name, "work");
        let own = svc.project_for(Path::new("/home/ana/notes"));
        assert_eq!((own.name.as_str(), own.root.as_path()), ("notes", Path::new("/home/ana/notes")));
        assert!(own.key.contains("desk"), "never the key of a project here: {}", own.key);
    }

    #[test]
    fn its_settings_are_the_windows_own() {
        let svc = away();
        let mut s = svc.settings();
        s.theme = "github-light".into();
        svc.save_settings(s);
        assert_eq!(svc.home().settings().theme, "github-light");
        assert_eq!(svc.settings().theme, "github-light");
        assert!(svc.is_away() && svc.is_demo() && !svc.home().is_away());
    }
}
