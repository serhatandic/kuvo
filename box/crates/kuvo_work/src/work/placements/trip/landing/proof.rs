//! The project and both staging directories are known by file identity.
//! All names inside an attempt are assigned before the first live change.
use super::*;

#[derive(Default, Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    device: u64,
    file: String,
    created: Option<String>,
}
impl Identity {
    pub fn of(path: &Path) -> io::Result<Self> {
        let stamp = kuvo_os::files::file_stamp(path)?;
        Ok(Self {
            device: stamp.device,
            file: stamp.file.to_string(),
            created: stamp.created_ns.map(|n| n.to_string()),
        })
    }
    fn directory(path: &Path) -> io::Result<Self> {
        if !fs::symlink_metadata(path)?.is_dir() {
            return Err(changed("The folder"));
        }
        Self::of(path)
    }
    pub fn same(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
            && Self::of(path).is_ok_and(|id| &id == self)
    }
}

#[derive(Default, Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
pub(super) struct Project {
    work: Identity,
    pub git: Option<(PathBuf, Identity)>,
    pointer: Option<Identity>,
    pointer_digest: Option<String>,
}

impl Project {
    pub fn read(folder: &Path) -> io::Result<Self> {
        let work = Identity::directory(folder)?;
        let dot = folder.join(".git");
        let (git, pointer) = if dot.try_exists()? {
            let dir = PathBuf::from(Git::at(folder).text(&["rev-parse", "--absolute-git-dir"])?);
            let id = Identity::directory(&dir)?;
            (Some((dir, id)), Some(Identity::of(&dot)?))
        } else {
            (None, None)
        };
        let pointer_digest = if dot.is_file() {
            Some(pack::digest_of(&dot)?)
        } else {
            None
        };
        Ok(Self {
            work,
            git,
            pointer,
            pointer_digest,
        })
    }
    pub fn check(&self, folder: &Path) -> io::Result<()> {
        if Identity::directory(folder)? != self.work {
            return Err(changed("The project folder"));
        }
        let dot = folder.join(".git");
        match &self.git {
            Some((path, id))
                if Some(Identity::of(&dot)?) == self.pointer
                    && Identity::directory(path)? == *id
                    && match &self.pointer_digest {
                        Some(hash) => pack::verified(&dot, hash)?,
                        None => true,
                    } =>
            {
                Ok(())
            }
            None if !dot.try_exists()? => Ok(()),
            _ => Err(changed("The Git folder")),
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct FileProof {
    pub identity: Identity,
    pub digest: String,
    pub bits: u16,
}
impl FileProof {
    pub fn read(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() {
            return Err(damaged());
        }
        Ok(Self {
            identity: Identity::of(path)?,
            digest: pack::digest_of(path)?,
            bits: kuvo_os::files::permission_bits(&meta),
        })
    }
    pub fn matches(&self, path: &Path) -> io::Result<bool> {
        Ok(self.identity.same(path) && pack::verified(path, &self.digest)?)
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Change {
    pub before: Option<FileProof>,
    pub after: Option<FileProof>,
}
#[derive(Serialize, Deserialize)]
struct Area {
    directory: PathBuf,
    identity: Identity,
}

impl Area {
    fn make(parent: &Path, leaf: &str) -> io::Result<Self> {
        let directory = parent.join(leaf);
        fs::create_dir(&directory)?;
        files::private_folder(&directory)?;
        files::sync_parent(&directory)?;
        let identity = Identity::directory(&directory)?;
        Ok(Self {
            directory,
            identity,
        })
    }
    fn check(&self, parent: &Path, leaf: &str) -> io::Result<()> {
        if self.directory != parent.join(leaf)
            || Identity::directory(&self.directory)? != self.identity
        {
            return Err(changed("The landing folder"));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Attempt {
    pub project: Project,
    pub id: String,
    files: Area,
    index: Option<Area>,
    pub edits: BTreeMap<String, Change>,
    pub stage: Option<Change>,
}
impl Attempt {
    pub fn local(&self, path: &Path) -> io::Result<bool> {
        Ok(Identity::of(path)?.device == self.project.work.device)
    }
    pub fn work(&self) -> &Path {
        &self.files.directory
    }
    pub fn index(&self) -> &Path {
        self.index
            .as_ref()
            .unwrap_or(&self.files)
            .directory
            .as_path()
    }
    pub fn name(&self, name: &str, side: &str) -> PathBuf {
        self.work()
            .join(format!("{side}-{}", hex::encode(Sha256::digest(name))))
    }
    pub fn ensure(&self, job: &Landing) -> io::Result<()> {
        self.project.check(&job.folder)?;
        if !self.edits.keys().all(|n| valid(n))
            || self.id.len() != 20
            || !self.id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(damaged());
        }
        let (work, index) = job.parents(&self.project)?;
        let leaf = format!(".kuvo-landing-{}", self.id);
        self.files.check(&work, &leaf)?;
        match (&self.index, index) {
            (Some(dir), Some(parent)) => dir.check(&parent, &leaf),
            (None, None) => Ok(()),
            _ => Err(damaged()),
        }
    }
}
impl Landing {
    fn parents(&self, project: &Project) -> io::Result<(PathBuf, Option<PathBuf>)> {
        let own = Identity::directory(&self.journal)?.device;
        let git = project.git.as_ref();
        let work = if own == project.work.device {
            self.journal.clone()
        } else if let Some((dir, stamp)) = git
            && stamp.device == project.work.device
        {
            dir.clone()
        } else if let Some(parent) = self.folder.parent()
            && Identity::directory(parent)?.device == project.work.device
        {
            parent.to_owned()
        } else if git.is_some() {
            return Err(changed("The Git worktree volume"));
        } else {
            self.folder.clone()
        };
        let index = git
            .filter(|(_, id)| id.device != project.work.device)
            .map(|(dir, _)| dir.clone());
        Ok((work, index))
    }
    pub(super) fn workspace(&self, plan: &Plan) -> io::Result<Attempt> {
        plan.project.check(&self.folder)?;
        let mut bytes = [0u8; 10];
        getrandom::fill(&mut bytes).map_err(|_| damaged())?;
        let id = hex::encode(bytes);
        let (parent, other) = self.parents(&plan.project)?;
        let leaf = format!(".kuvo-landing-{id}");
        let work = Area::make(&parent, &leaf)?;
        let index = other.map(|dir| Area::make(&dir, &leaf)).transpose()?;
        Ok(Attempt {
            project: plan.project.clone(),
            id,
            files: work,
            index,
            edits: Default::default(),
            stage: None,
        })
    }
    pub(super) fn attempt(&self, plan: &Plan) -> io::Result<Attempt> {
        let a: Attempt = serde_json::from_reader(kuvo_os::files::open_plain(
            &self.dir(plan.action).join("attempt.json"),
        )?)?;
        if a.project != plan.project || a.edits.keys().ne(plan.edits.keys()) {
            return Err(damaged());
        }
        a.ensure(self)?;
        Ok(a)
    }
}
