//! The built-in commands live in `chatterino_session::commands`, shared
//! with the GPUI renderer. This is what they need from the egui app: its
//! [`CommandHost`].

use chatterino_core::layout::SplitId;
pub use chatterino_session::commands::{
    CommandHost, Commands, completion_items, load, pin, run_input, save,
};
use chatterino_session::{Session, commands};

use super::ChatterinoApp;

impl CommandHost for ChatterinoApp {
    fn session(&self) -> &Session {
        &self.session
    }

    fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    fn commands(&self) -> &Commands {
        &self.commands
    }

    fn split_showing(&self, channel: &str) -> Option<SplitId> {
        ChatterinoApp::split_showing(self, channel)
    }

    fn main_selected_split(&mut self) -> Option<SplitId> {
        ChatterinoApp::main_selected_split(self)
    }

    fn open_user_card(&mut self, split: SplitId, user: &str, channel: &str) {
        ChatterinoApp::open_user_card(self, split, user, channel);
    }

    fn open_in_popup(&mut self, channel: &str) {
        ChatterinoApp::open_in_popup(self, channel);
    }

    fn popup_split(&mut self, split: SplitId) {
        ChatterinoApp::popup_split(self, split);
    }

    fn open_streamlink(&mut self, channel_or_url: &str) {
        crate::streamlink::request(channel_or_url);
    }

    fn copy_text(&mut self, text: String) {
        self.ctx.copy_text(text);
    }

    fn clear_messages(&mut self, split: SplitId) {
        self.chat_view.clear_messages(split);
    }
}

impl ChatterinoApp {
    /// The values custom command `{variables}` refer to.
    pub(super) fn command_env(&self, channel_name: &str) -> chatterino_core::commands::CommandEnv {
        commands::command_env(&self.session, channel_name)
    }

    /// Adds a system message to a channel (`Channel::addSystemMessage`).
    pub(super) fn add_system_message(&mut self, channel: &str, text: &str) {
        CommandHost::add_system_message(self, channel, text);
    }
}
