mod form;
mod layout;
mod sketch;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ocs_plugin_api::dialog::{DialogActionResponse as Act, DialogDef, DialogEvent, DialogResponse, DialogValue as Value};
use ocs_plugin_api::host::codec::Handle;
use ocs_plugin_api::host::{CommandStep, HostApi, InteractiveCommand};
use ocs_plugin_api::ipc::protocol::PluginRequest;

use super::section;
use crate::bridge;
use crate::civiel::api::{self, Args};
use crate::civiel::as_profiel;
use crate::lang::tr;
use form::{Form, LineInDrawing};

type Values = HashMap<String, Value>;

static LAST: Mutex<Option<Form>> = Mutex::new(None);

pub fn title() -> &'static str {
    tr("Taludstabiliteit", "Slope stability")
}

struct Window {
    form: Arc<Mutex<Form>>,
    picking: bool,
}

pub fn open(host: &mut dyn HostApi) {
    let mut form = LAST.lock().unwrap().clone().unwrap_or_default();
    form.start_again();
    let selected = match host.selection().as_slice() {
        [one] => form.pick(*one, None).is_ok(),
        _ => false,
    };
    let window = Window { form: Arc::new(Mutex::new(form)), picking: !selected };
    if selected {
        window.sample(false);
    }
    bridge::start_interactive(host, Box::new(window));
}

impl Form {
    fn pick(&mut self, handle: Handle, at: Option<[f64; 3]>) -> Result<(), String> {
        let doc = bridge::partial_document(&[handle], 1)?;
        let (alignment, line, _) = as_profiel::axis_or_section_line(&doc, Some(handle))?;
        let f = bridge::target().map_or(1.0, |t| t.unit_factor);
        let stations = alignment.stationing(f);
        let station = |along: f64| stations.typed(along / f);
        let chosen = LineInDrawing::new(bridge::target().map(|t| t.tab_id), line, alignment.at(0.0).0);
        let pointed_at = at.map(|p| station(alignment.station_offset([p[0], p[1]]).0));
        let across = !alignment.name.is_empty() && !doc.get_entity(line).is_some_and(as_profiel::is_section_line);
        self.choose(chosen, across, station(alignment.length() / 2.0), pointed_at);
        Ok(())
    }
}

fn show(shared: &Arc<Mutex<Form>>) {
    loop {
        let (run, values) = {
            let mut form = shared.lock().unwrap();
            (form.run, form.live())
        };
        let sent = bridge::request(PluginRequest::UpdatePanel { panel_id: title().into(), values });
        if sent.is_err() || shared.lock().unwrap().run == run {
            return;
        }
    }
}

fn sample(shared: &Arc<Mutex<Form>>, then_calculate: bool) {
    let (run, sampled, asked) = {
        let mut form = shared.lock().unwrap();
        form.profile = None;
        form.problem = None;
        form.sampling = false;
        form.sampled += 1;
        (form.next_run(), form.sampled, form.place().map(|place| (form.options.clone(), place, form.extension())))
    };
    let (options, place, extension) = match asked {
        Ok((options, place, Ok(extension))) => (options, place, extension),
        Ok((_, _, Err(why))) | Err(why) => {
            shared.lock().unwrap().problem = Some(why);
            return;
        }
    };
    shared.lock().unwrap().sampling = true;
    let shared = Arc::downgrade(shared);
    bridge::spawn_command(move || {
        let answer = section::sample(&options, &place, section::Surface::Auto, extension);
        let older = section::older_results();
        let Some(shared) = shared.upgrade() else { return };
        let mut form = shared.lock().unwrap();
        if form.sampled != sampled {
            return;
        }
        form.sampling = false;
        form.older = older;
        match answer {
            Ok(profile) => form.profile = Some(Arc::new(profile)),
            Err(why) => form.problem = Some(why),
        }
        let ready = form.problem.is_none() && form.run == run;
        drop(form);
        if then_calculate && ready {
            calculate(&shared);
        }
        show(&shared);
        for pause in [300, 1200] {
            std::thread::sleep(Duration::from_millis(pause));
            if shared.lock().unwrap().sampled != sampled {
                return;
            }
            show(&shared);
        }
    });
}

fn calculate(shared: &Arc<Mutex<Form>>) {
    let (run, asked) = {
        let mut form = shared.lock().unwrap();
        let asked = form.request();
        form.use_inputs();
        (form.next_run(), asked)
    };
    let Ok((options, profile, request)) = asked else { return };
    shared.lock().unwrap().calculating = true;
    let shared = Arc::downgrade(shared);
    bridge::spawn_command(move || {
        let answer = section::calculate(&options, profile, request, &|_| {});
        let Some(shared) = shared.upgrade() else { return };
        let mut form = shared.lock().unwrap();
        if form.run != run {
            return;
        }
        form.calculating = false;
        match answer {
            Ok(calculation) => form.result = Some((options, Arc::new(calculation))),
            Err(why) => form.failed = Some(why),
        }
        drop(form);
        show(&shared);
    });
}

impl Window {
    fn form(&self) -> MutexGuard<'_, Form> {
        self.form.lock().unwrap()
    }

    fn sample(&self, then_calculate: bool) {
        sample(&self.form, then_calculate);
    }

    fn replaced(&self) -> Act {
        Act::ReplaceDialog(Box::new(self.form().layout()))
    }

    fn updated(&self) -> Act {
        Act::UpdateValues(self.form().live())
    }

    fn layers_changed(&self, event: &DialogEvent) -> Option<Act> {
        let mut form = self.form();
        match (event.control_id.as_str(), event.action.as_str(), &event.value) {
            ("layers", "remove_row", Some(Value::Number(row))) => form.remove_layer(*row as usize),
            ("layers", _, Some(Value::Choice { index, .. })) => {
                form.select(*index);
                drop(form);
                return Some(self.updated());
            }
            ("add", ..) => form.add_layer(),
            _ => return None,
        }
        form.next_run();
        drop(form);
        Some(self.updated())
    }

    fn set_button(&self, id: &str) -> Option<Act> {
        let mut form = self.form();
        match id {
            "open_set" => form.open_set(),
            "save_set" => form.save_set(),
            "remove_set" => form.remove_set(),
            _ => return None,
        }
        drop(form);
        Some(self.replaced())
    }

    fn action(&mut self, event: &DialogEvent) -> Act {
        let id = event.control_id.as_str();
        let change = self.form().read(&event.current_values);
        if event.action == "submit" {
            let mut form = self.form();
            if form.result.is_some() {
                return Act::Submit;
            }
            form.draw_early = true;
            drop(form);
            return self.updated();
        }
        if let Some(answer) = self.layers_changed(event).or_else(|| self.set_button(id)) {
            return answer;
        }
        match id {
            "pick" => {
                self.picking = true;
                return Act::Close;
            }
            "calculate" => calculate(&self.form),
            "lengthen" => {
                self.form().lengthen();
                self.sample(true);
                return self.replaced();
            }
            _ => match change {
                form::Change::Section => self.sample(false),
                form::Change::Input => {
                    self.form().next_run();
                }
                form::Change::Nothing => {}
            },
        }
        self.updated()
    }
}

impl InteractiveCommand for Window {
    fn prompt(&self) -> String {
        tr("Taludstabiliteit: wijs een lijn dwars over het talud aan, of een as", "Slope stability: pick a line across the slope, or an alignment").into()
    }

    fn on_point(&mut self, _: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }

    fn needs_object_pick(&self) -> bool {
        self.picking
    }

    fn on_object_pick(&mut self, handle: Handle, at: [f64; 3]) -> CommandStep {
        let picked = self.form().pick(handle, Some(at));
        match picked {
            Ok(()) => {
                self.picking = false;
                self.sample(false);
            }
            Err(why) => bridge::push_error(&why),
        }
        CommandStep::NeedPoint
    }

    fn on_enter(&mut self) -> CommandStep {
        if self.form().line.is_none() {
            return CommandStep::Cancel;
        }
        self.picking = false;
        CommandStep::NeedPoint
    }

    fn modal_dialog(&self) -> Option<DialogDef> {
        (!self.picking).then(|| self.form().layout())
    }

    fn on_dialog_action(&mut self, event: DialogEvent) -> Act {
        self.action(&event)
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        *LAST.lock().unwrap() = Some(self.form().clone());
        if self.picking {
            return CommandStep::NeedPoint;
        }
        let result = self.form().result.take();
        if let (DialogResponse::Submitted(_), Some((options, calculation))) = (response, result) {
            bridge::spawn_command(move || {
                let typed = Args::of_a_line(options.typed.as_deref().unwrap_or_default());
                let drawn = section::Request::of(&typed, &crate::civiel::settings())
                    .and_then(|(options, _)| bridge::as_one_step(title(), || bridge::with_signs_of_life(title(), |_| section::draw(&options, &calculation))));
                match drawn {
                    Ok(said) => bridge::info(&api::with_notes(said)),
                    Err(why) => bridge::error(&format!("{}: {why}", title())),
                }
            });
        }
        self.form().next_run();
        CommandStep::Done
    }
}
