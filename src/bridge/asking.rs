use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use ocs_plugin_api::host::{PluginRequestError, PluginRequestSender};
use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};

const DRAWING_ANSWERS_WITHIN: Duration = Duration::from_secs(30);
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(10);

static COMMANDS_OPEN: AtomicUsize = AtomicUsize::new(0);
static STEPS: AtomicU64 = AtomicU64::new(0);
thread_local! { static HOST_WAITS_FOR_THIS_THREAD: Cell<bool> = const { Cell::new(false) }; }

pub(super) fn host_waits_for_this_thread() -> bool {
    HOST_WAITS_FOR_THIS_THREAD.get()
}

pub(super) fn the_host_waits_for_this_thread(waits: bool) {
    HOST_WAITS_FOR_THIS_THREAD.set(waits);
}

pub(super) struct HostStep;

impl HostStep {
    pub(super) fn begin() -> Self {
        the_host_waits_for_this_thread(true);
        STEPS.fetch_add(1, SeqCst);
        Self
    }
}

impl Drop for HostStep {
    fn drop(&mut self) {
        STEPS.fetch_add(1, SeqCst);
    }
}

pub(super) struct OpenCommand;

impl OpenCommand {
    pub(super) fn new() -> Self {
        STEPS.fetch_add(1, SeqCst);
        COMMANDS_OPEN.fetch_add(1, SeqCst);
        Self
    }
}

impl Drop for OpenCommand {
    fn drop(&mut self) {
        STEPS.fetch_add(1, SeqCst);
        COMMANDS_OPEN.fetch_sub(1, SeqCst);
    }
}

fn is_message(req: &PluginRequest) -> bool {
    matches!(req, PluginRequest::PushInfo(_) | PluginRequest::PushOutput(_) | PluginRequest::PushError(_))
}

fn asks_to_send_again(answer: &PluginResponse) -> bool {
    matches!(answer, PluginResponse::Error(e) if e.contains("send it again"))
}

fn comes_from_a_stand_in(answer: &PluginResponse) -> bool {
    asks_to_send_again(answer) || refusal(answer).is_some_and(|e| e.contains("not supported by this host"))
}

fn refusal(answer: &PluginResponse) -> Option<&String> {
    use PluginResponse as A;
    match answer {
        A::EntityPage(Err(e)) | A::GetEntitiesBatchResult(Err(e)) | A::EntityTransactionResult(Err(e)) | A::SetDrawOrderResult(Err(e)) => Some(e),
        A::XRecordEntries(Err(e)) | A::XRecordNames(Err(e)) | A::ReadXRecordsResult(Err(e)) | A::ListXRecordsWithEntriesResult(Err(e)) => Some(e),
        A::XRecordCreateResult(Err(e)) | A::XRecordUpdateResult(Err(e)) | A::XRecordDeleteResult(Err(e)) | A::UpdateXRecordsResult(Err(e)) => Some(e),
        A::SelectionResult(Err(e)) | A::SystemVariableResult(Err(e)) | A::GeoLocationSet(Err(e)) | A::GeoLocationRemoved(Err(e)) => Some(e),
        A::TableResult(Err(e)) | A::CommandResult(Err(e)) | A::SolidResult(Err(e)) => Some(e),
        _ => None,
    }
}

fn may_come_from_a_stand_in(answer: &PluginResponse) -> bool {
    use PluginResponse as A;
    match answer {
        A::Ok | A::Bool(false) | A::OptHandle(None) | A::Record(None) | A::SystemVariable(None) | A::DocumentPath(None) => true,
        A::Handle(handle) => handle.is_null(),
        A::Handles(handles) => handles.iter().all(|handle| handle.is_null()),
        A::Bools(each) => !each.contains(&true),
        A::Selection(handles) => handles.is_empty(),
        A::Document(document) => document.entities().next().is_none(),
        _ => comes_from_a_stand_in(answer),
    }
}

fn not_done() -> PluginRequestError {
    PluginRequestError(crate::lang::tr(
        "de tekening was bezet met een ander commando, dus dit is niet gedaan. Rond dat commando af en probeer het opnieuw",
        "the drawing was busy with another command, so this was not done. Finish that command and try again",
    ).into())
}

#[derive(Default)]
pub(super) struct Asking {
    reached_after: AtomicU64,
}

impl Asking {
    pub(super) fn ask(&self, sender: &dyn PluginRequestSender, req: PluginRequest) -> Result<PluginResponse, PluginRequestError> {
        if host_waits_for_this_thread() {
            return sender.request(req).and_then(|answer| if asks_to_send_again(&answer) { Err(not_done()) } else { Ok(answer) });
        }
        let is_message = is_message(&req);
        let once_more = bincode::serialize(&req).map_err(|e| PluginRequestError(e.to_string()))?;
        let mut first = Some(req);
        let started = Instant::now();
        loop {
            let steps = STEPS.load(SeqCst);
            if is_message || self.reaches_the_drawing(sender)? {
                let req = match first.take() {
                    Some(req) => req,
                    None => bincode::deserialize(&once_more).map_err(|e| PluginRequestError(e.to_string()))?,
                };
                let answer = sender.request(req)?;
                if !asks_to_send_again(&answer) && (is_message || !may_come_from_a_stand_in(&answer) || undisturbed_since(steps, sender)?) {
                    return Ok(answer);
                }
            }
            if started.elapsed() >= DRAWING_ANSWERS_WITHIN {
                return Err(not_done());
            }
            std::thread::sleep(ASK_AGAIN_AFTER);
        }
    }

    pub(super) fn arrives_unanswered(&self, sender: &dyn PluginRequestSender) -> Result<bool, PluginRequestError> {
        Ok(COMMANDS_OPEN.load(SeqCst) == 0 && self.reaches_the_drawing(sender)?)
    }

    fn reaches_the_drawing(&self, sender: &dyn PluginRequestSender) -> Result<bool, PluginRequestError> {
        let steps = STEPS.load(SeqCst);
        if self.reached_after.load(SeqCst) == steps {
            return Ok(true);
        }
        let reached = drawing_answers(sender)?;
        if reached {
            self.reached_after.store(steps, SeqCst);
        }
        Ok(reached)
    }
}

fn drawing_answers(sender: &dyn PluginRequestSender) -> Result<bool, PluginRequestError> {
    sender.request(PluginRequest::UpdateXRecords { updates: Vec::new() }).map(|answer| !comes_from_a_stand_in(&answer))
}

fn undisturbed_since(steps: u64, sender: &dyn PluginRequestSender) -> Result<bool, PluginRequestError> {
    Ok((COMMANDS_OPEN.load(SeqCst) == 0 || drawing_answers(sender)?) && STEPS.load(SeqCst) == steps)
}
