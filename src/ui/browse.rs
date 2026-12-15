use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use eframe::egui;

use crate::lang::tr;

#[derive(Default)]
pub struct Browse(Option<Receiver<Option<PathBuf>>>);

impl Browse {
    pub fn button(&mut self, ui: &mut egui::Ui, field: &mut String, title: &str, filter: &str, extensions: &[&str]) -> Option<PathBuf> {
        let picked = match self.0.as_ref().map(Receiver::try_recv) {
            Some(Ok(p)) => Some(p),
            Some(Err(TryRecvError::Disconnected)) => Some(None),
            Some(Err(TryRecvError::Empty)) | None => None,
        };
        if picked.is_some() {
            self.0 = None;
        }
        let picked = picked.flatten();
        if let Some(p) = &picked {
            *field = p.to_string_lossy().into_owned();
        }
        let open = self.0.is_some();
        let button = ui.add_enabled(!open, egui::Button::new(tr("Bladeren…", "Browse…")));
        if button.clicked() {
            let (tx, rx) = channel();
            let ctx = ui.ctx().clone();
            let (title, filter) = (title.to_owned(), filter.to_owned());
            let extensions: Vec<String> = extensions.iter().map(|e| e.to_string()).collect();
            let dir = start_dir(field);
            std::thread::spawn(move || {
                let mut dialog = rfd::FileDialog::new().set_title(title).add_filter(filter, &extensions);
                if let Some(dir) = dir {
                    dialog = dialog.set_directory(dir);
                }
                let _ = tx.send(dialog.pick_file());
                ctx.request_repaint();
            });
            self.0 = Some(rx);
        }
        picked
    }
}

fn start_dir(field: &str) -> Option<PathBuf> {
    let p = Path::new(field.trim().trim_matches('"'));
    let dir = if p.is_dir() { p } else { p.parent()? };
    (!dir.as_os_str().is_empty() && dir.is_dir()).then(|| dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::start_dir;

    #[test]
    fn starts_in_the_folder_of_the_current_path() {
        let dir = std::env::temp_dir();
        let file = dir.join("bestaat-niet.gml");
        assert_eq!(start_dir(&file.to_string_lossy()), Some(dir.clone()));
        assert_eq!(start_dir(&format!("\"{}\"", dir.display())), Some(dir));
        assert_eq!(start_dir(""), None);
        assert_eq!(start_dir("bestand.gml"), None);
        assert_eq!(start_dir("/bestaat/niet/x.gml"), None);
    }
}
