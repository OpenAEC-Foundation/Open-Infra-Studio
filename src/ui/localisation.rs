use super::*;
use crate::{
    lang::tr,
    localisation::{self, Region},
};
impl App {
    pub(super) fn project_region(&mut self, ui: &mut egui::Ui, id: &str) {
        let site = bridge::site();
        let before = site.as_ref().map_or(localisation::current(), |s| s.region);
        let mut region = before;
        ui.add_enabled_ui(site.is_some(), |ui| {
            egui::ComboBox::from_id_salt(("project-region", id))
                .selected_text(region.label())
                .show_ui(ui, |ui| {
                    for choice in localisation::REGIONS {
                        ui.selectable_value(&mut region, choice, choice.label());
                    }
                });
        });
        let Some(site) = site.filter(|_| before != region) else { return };
        match bridge::save_site(&Site { region, region_chosen: true, ..site }) {
            Ok(()) => {
                self.draft.region = region;
                self.draft.region_chosen = true;
                self.ok(tr(
                    "Projectregio opgeslagen in de tekening.",
                    "Project region stored in the drawing.",
                ));
            }
            Err(e) => self.err(e),
        }
    }

    pub(super) fn localisation_page(&mut self, ui: &mut egui::Ui) {
        page_header(
            ui,
            "globe",
            tr("Localisatie", "Localisation"),
            tr(
                "Taal, projectregio en regionale databronnen.",
                "Language, project region and regional data sources.",
            ),
        );
        group(ui, tr("Toepassing", "Application"), |ui| {
            super::super::library::language_switch(ui);
            let mut lock = crate::settings::lock_imported_layers();
            if ui.checkbox(&mut lock, tr(
                "Geïmporteerde lagen vergrendelen",
                "Lock imported layers",
            )).changed() {
                if let Err(error) = crate::settings::save_lock_imported_layers(lock) {
                    self.err(format!("{} {error}", tr(
                        "De instelling kon niet worden opgeslagen.",
                        "The setting could not be saved.",
                    )));
                }
            }
            ui.label(tr("De standaardregio bepaalt het lint na herstart. Taal en regio zijn onafhankelijk.","The default region sets the ribbon after restart. Language and region are independent."));
        });
        let site = bridge::site();
        group(ui, tr("Projectregio", "Project region"), |ui| {
            self.project_region(ui, "page");
            if let Some(site) = &site {
                ui.label(format!("{} · {}", site.label, site.crs));
            } else {
                ui.label(tr(
                    "Stel eerst een projectlocatie in om de regio in de tekening te bewaren.",
                    "Set a project location first to store the region in the drawing.",
                ));
            }
            ui.label(tr("Een regiowijziging verplaatst geen geometrie en wijzigt geen CRS, tekeneenheden of hoogtedatum.","Changing region does not move geometry or change the CRS, drawing units or vertical datum."));
        });
        let region = bridge::site().map_or(localisation::current(), |s| s.region);
        group(ui, region.label(), |ui| {
            ui.label(region.guidance());
            ui.label(format!(
                "{}: {}",
                tr("Tekenstandaard", "Drawing standard"),
                region.standard()
            ));
            if let Some(target) = bridge::target() {
                ui.label(format!(
                    "{}: {}",
                    tr("Tekeneenheden per meter", "Drawing units per metre"),
                    target.unit_factor
                ));
            }
            if ui
                .button(tr("Regionale services openen", "Open regional services"))
                .clicked()
            {
                self.svc.regional(region);
                self.tab = Tab::Services;
            }
            if region == Region::UnitedStates {
                ui.label(tr("International foot = 0,3048 m. Historische US survey foot = 1200/3937 m. Bron- en tekeneenheden moeten apart worden vastgesteld.","International foot = 0.3048 m. Historical US survey foot = 1200/3937 m. Source and drawing units must be identified separately."));
                ui.label(tr("SPCS2022/het gemoderniseerde NSRS staat op 31 oktober 2026 nog op de NGS-bètasite. Controleer de actuele officiële status en de projecteisen.","As of 31 October 2026, SPCS2022/modernized NSRS tools remain on the NGS beta site. Check current official status and project requirements."));
            }
            for &(label, url) in region.references() {
                ui.hyperlink_to(label, url);
            }
        });
    }
}
