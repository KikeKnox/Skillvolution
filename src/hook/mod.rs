mod clients;
mod reminder;
mod session;
mod suggest;

pub use clients::{
    client_tool_use, devin_approve, devin_session_end, devin_session_start, devin_stop,
    devin_stop_as, devin_tool_use, tool_use,
};
pub use reminder::{
    CODEX_WORK_TOOLS, CURSOR_WORK_TOOLS, DEVIN_WORK_TOOLS, GEMINI_WORK_TOOLS, STOP_REASON,
    WORK_TOOLS, plugin_delegation, plugin_reminder, stop, transcript_stop, transcript_stop_as,
};
pub use session::{session_start, session_start_recorded};
/// The context `hook prompt` prints on every prompt: fixed, so it never depends on (or
/// stores) what the user wrote. The OpenCode plugin keeps a copy (tested equal).
pub const PROMPT_REMINDER: &str = "Skillvolution: if this task is not trivial, first call search_skills (query in English, as the tool asks) and get_skill any clear match; before delegating to a subagent, call search_agents.";

pub use suggest::{keywords, relevant_skills};
