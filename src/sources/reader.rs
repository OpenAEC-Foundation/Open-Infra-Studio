use std::path::PathBuf;

use serde_json::{Map, Value as Json};

use crate::gis::reach::Nearness;
use crate::gis::routes::LedTo;
use crate::sources::form::Form;
use crate::sources::{near, own_file, store};

#[derive(Clone, Debug, Default)]
pub enum ReadFrom {
    #[default]
    Program,
    FormFile(PathBuf),
    Drawing { digest: String, shipped: bool },
    Picked(PathBuf),
    Typed { up_to: Nearness, led_to: LedTo },
}

impl ReadFrom {
    pub fn typed(up_to: Nearness) -> ReadFrom {
        ReadFrom::Typed { up_to, led_to: LedTo::default() }
    }
}

impl PartialEq for ReadFrom {
    fn eq(&self, _: &ReadFrom) -> bool {
        true
    }
}

pub(super) enum Reader {
    Program(String),
    Installed(String),
    Elsewhere(PathBuf),
    Drawing(String),
}

impl Reader {
    pub fn of(form: &Form) -> Option<Reader> {
        match &form.read_from {
            ReadFrom::Program => Some(Reader::Program(form.id.clone())),
            ReadFrom::FormFile(path) if path.parent().is_some_and(store::is_own_folder) => Some(Reader::Installed(path.file_stem()?.to_str()?.to_owned())),
            ReadFrom::FormFile(path) => Some(Reader::Elsewhere(path.canonicalize().ok()?)),
            ReadFrom::Drawing { digest, .. } => Some(Reader::Drawing(digest.clone())),
            ReadFrom::Picked(_) | ReadFrom::Typed { .. } => None,
        }
    }

    pub fn key(&self) -> String {
        match self {
            Reader::Program(id) => format!("program:{id}"),
            Reader::Installed(id) => id.clone(),
            Reader::Elsewhere(path) => format!("form:{}", path.display()),
            Reader::Drawing(digest) => format!("drawing:{digest}"),
        }
    }
}

pub(super) struct Remembered(pub &'static str);

impl Remembered {
    fn path(&self) -> PathBuf {
        crate::settings::path().with_file_name(self.0)
    }

    pub fn of(&self, reader: &str) -> Option<Json> {
        let mut all: Json = serde_json::from_str(&std::fs::read_to_string(self.path()).ok()?).ok()?;
        all.get_mut(reader).map(Json::take)
    }

    pub fn change(&self, edit: impl FnOnce(&mut Map<String, Json>)) -> Result<(), String> {
        let path = self.path();
        let _lock = crate::settings::hold(&path)?;
        crate::settings::update(&path, edit)
    }

    pub fn put(&self, reader: &str, what: Json) -> Result<(), String> {
        self.change(|all| {
            all.insert(reader.to_owned(), what);
        })
    }

    pub fn forget(&self, reader: &str) -> Result<(), String> {
        if self.of(reader).is_none() {
            return Ok(());
        }
        self.change(|all| {
            all.remove(reader);
        })
    }
}

pub fn installed_as(id: &str, form: &Form) -> Result<(), String> {
    let to = Reader::Installed(id.to_owned());
    own_file::hand_over(form, &to)?;
    near::hand_over(form, &to)
}

pub fn drawn_as(digest: String, form: &Form) -> Result<Option<crate::bridge::Put>, String> {
    let to = Reader::Drawing(digest);
    near::hand_over(form, &to)?;
    own_file::hand_over(form, &to)
}

pub fn forget(id: &str) -> Result<(), String> {
    let reader = Reader::Installed(id.to_owned()).key();
    own_file::CHOICES.forget(&reader)?;
    near::PERMITTED.forget(&reader)
}
