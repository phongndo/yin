//! The repository as one read of it finds it. A review, the stack beside it and what the picker
//! offers all turn on the same few facts: what is on disk, where HEAD is, and the base. Each is
//! asked of Git once for the whole read, by whoever needs it first, so they are never asked twice
//! and never disagree.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::OnceCell;

use crate::git::{self, Head, Named, Result, Status};

type Base = Arc<OnceCell<Result<Option<String>>>>;

pub struct Moment {
    root: PathBuf,
    /// What the repository was looked at as, when it was (`saw`): what is read after is as new.
    status: std::sync::OnceLock<Status>,
    head: OnceCell<Result<Head>>,
    /// Its branches and tags, where they were read before anything that turns on them.
    refs: std::sync::OnceLock<String>,
    /// What was asked of a name before it was known to be the base's.
    named: Mutex<HashMap<String, Arc<OnceCell<Option<Named>>>>>,
    /// The base each request for one names.
    bases: Mutex<HashMap<Option<String>, Base>>,
}

impl Moment {
    pub fn new(root: &Path) -> Moment {
        Moment {
            root: root.to_path_buf(),
            status: Default::default(),
            head: OnceCell::new(),
            refs: Default::default(),
            named: Mutex::default(),
            bases: Mutex::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Takes what a look at the repository found, before anything is asked that follows from it.
    pub fn saw(&self, status: Status) {
        let _ = self.status.set(status);
    }

    /// Takes its branches and tags, as `git::refs` reads them, before the base is asked for.
    pub fn has(&self, refs: String) {
        let _ = self.refs.set(refs);
    }

    pub fn status(&self) -> Option<&Status> {
        self.status.get()
    }

    /// Whether anything is uncommitted, or that could not be told.
    pub fn dirty(&self) -> bool {
        self.status().is_none_or(|status| status.dirty)
    }

    /// The commit the working tree sits on, and what to call it.
    pub async fn head(&self) -> Result<&Head> {
        self.head.get_or_init(|| git::head_and_branch(&self.root, self.status())).await.as_ref().map_err(Clone::clone)
    }

    /// The base by name: the one requested, else the one a pull request would target.
    pub async fn base(&self, requested: Option<&str>) -> Result<Option<String>> {
        let cell = self.bases.lock().unwrap().entry(requested.map(String::from)).or_default().clone();
        let find = || async {
            // Where the likely one leads is asked while Git says which it is: one step, not three.
            let likely = requested.map(String::from).or_else(|| git::likely_base(self.refs.get()?));
            let ask = async {
                if let Some(name) = likely {
                    let cell = self.named.lock().unwrap().entry(name.clone()).or_default().clone();
                    cell.get_or_init(|| git::named(&self.root, &name)).await;
                }
            };
            tokio::join!(ask, git::find_base(self, requested)).1
        };
        cell.get_or_init(find).await.clone()
    }

    /// What `name` names, if that was asked and Git could say; it is asked anew otherwise.
    pub async fn named(&self, name: &str) -> Option<Named> {
        let cell = self.named.lock().unwrap().get(name).cloned()?;
        cell.get_or_init(|| git::named(&self.root, name)).await.clone()
    }
}
