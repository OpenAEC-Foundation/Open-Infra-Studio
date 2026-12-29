use std::sync::{Mutex, PoisonError};

use crate::bridge::{self, OpenedDrawing, Target};

pub struct FirstLooks<T>(Mutex<Vec<FirstLook<T>>>);

pub struct FirstLook<T> {
    drawing: OpenedDrawing,
    content: u64,
    pub shown: T,
}

impl<T> FirstLook<T> {
    pub fn still_shows(&self, content: u64) -> bool {
        self.content == content
    }
}

impl<T> FirstLooks<T> {
    pub const fn new() -> Self {
        FirstLooks(Mutex::new(Vec::new()))
    }

    pub fn keep(&self, target: &Target, content: u64, shown: T) {
        self.keep_again(FirstLook { drawing: target.opened(), content, shown });
    }

    pub fn keep_again(&self, look: FirstLook<T>) {
        let mut looks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        looks.retain(|other| other.drawing != look.drawing && other.drawing.is_open());
        looks.push(look);
    }

    pub fn take(&self, target: &Target) -> Option<FirstLook<T>> {
        let drawing = target.opened();
        let mut looks = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let at = looks.iter().position(|look| look.drawing == drawing)?;
        Some(looks.remove(at))
    }
}

pub fn content_of(told: &impl serde::Serialize) -> Result<u64, String> {
    serde_json::to_vec(told).map(|bytes| bridge::print(&bytes)).map_err(|e| e.to_string())
}
