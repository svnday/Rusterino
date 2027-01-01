//! Keeps a minimized window minimized while its taskbar button flashes.
//!
//! A flash only asks for attention; the user goes on with what they do.
//! But some versions of the Windows taskbar, and programs that watch it,
//! answer a flash by opening the window, and then what the user types in
//! a game goes to us. This decides which of those openings to refuse. The
//! window messages behind it are in `win32::flash`.
//!
//! What tells them apart: a click on the taskbar, Alt+Tab, Win+Tab and
//! Win+number first give the focus to the taskbar or the switcher, which
//! then open the window. A program that opens it by itself takes the
//! focus straight from the window the user is in. So does a hotkey tool
//! that the user told to open it (and the old Alt+Tab, which some tweak
//! tools bring back): those have to wait until the guard ends.

/// How long after a flash began an opening can be its doing, in
/// milliseconds: a short flash takes 4 to 5 seconds (see `flash_window`).
const AFTER_FLASH: u64 = 6_000;
/// Blinks that may be answered with an opening. The program in front loses
/// the focus for a moment each time, so it's better not to blink again.
const MAX_ANSWERS: u8 = 3;
/// What comes this soon after a refused opening belongs to the same blink.
const SAME_BLINK: u64 = 500;

/// A window of another program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Front {
    pub window: isize,
    /// The thread it belongs to.
    pub thread: u32,
}

/// The guard of one window.
#[derive(Debug, Default)]
pub struct FlashGuard {
    /// The program window the user is or was last in.
    front: Option<Front>,
    /// The user is still in `front`, as far as Windows has said.
    still_there: bool,
    /// When it stops guarding.
    ends: u64,
    /// The window was minimized after the flash began.
    was_open: bool,
    /// How many blinks of the flash were answered with an opening, and when
    /// the last one was.
    answers: u8,
    last_answer: u64,
    step: Step,
    /// The window that the focus was given back to, and when. Until that
    /// program has noticed, Windows says that no window has the focus.
    gave_back: Option<(isize, u64)>,
}

/// Where a change of focus is. Windows first tells every window of the
/// app that the app gets the focus, then the one window that gets it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Step {
    #[default]
    Idle,
    /// The app got the focus straight from `front`, not yet known for
    /// which of its windows.
    AppGotFocus,
    /// It was for this window: the focus goes back.
    GiveBack,
}

impl FlashGuard {
    /// The window starts to flash at `now`.
    pub fn flash(&mut self, minimized: bool, now: u64) {
        self.was_open = !minimized || (self.was_open && now < self.ends);
        self.ends = now + AFTER_FLASH;
        self.answers = 0;
    }

    /// Whether the flash should stop, as every blink of it gets answered
    /// with an opening.
    pub fn has_enough(&self) -> bool {
        self.answers >= MAX_ANSWERS
    }

    /// Whether it guards at `now`, or has focus to give back.
    pub fn is_on(&self, now: u64) -> bool {
        now < self.ends || self.step != Step::Idle
    }

    /// The user is in `front` now. `None` for anything that isn't a
    /// program's window, such as the taskbar.
    pub fn user_is_in(&mut self, front: Option<Front>) {
        // While the focus is taken, `front` is where it goes back to.
        if self.step != Step::Idle {
            return;
        }
        self.still_there = front.is_some();
        // Kept when it's none: the user may come back to it.
        self.front = front.or(self.front);
    }

    /// The app gets the focus from a window of thread `from`, which is the
    /// taskbar's or another one of the shell if `from_shell`. `true` when
    /// [`Self::settle`] should be called once that is over.
    pub fn app_gets_focus(
        &mut self,
        from: u32,
        from_shell: bool,
        minimized: bool,
        now: u64,
    ) -> bool {
        // The window of a Store app or a console counts as another
        // thread's than the one that Windows names here. And what
        // Windows said about the user may come late, so the shell's
        // threads are never taken for the window in front.
        let straight = self.front.is_some_and(|front| front.thread == from)
            || (self.still_there && !from_shell);
        if !straight {
            self.gave_back = None;
            if from_shell {
                // The user opens it before the focus went back.
                self.step = Step::Idle;
            }
        }
        if straight && minimized && now < self.ends && self.step == Step::Idle {
            self.step = Step::AppGotFocus;
            return true;
        }
        false
    }

    /// The window gets the focus. `true` to keep that from the app.
    pub fn window_gets_focus(&mut self, now: u64) -> bool {
        if self.step == Step::AppGotFocus {
            self.step = Step::GiveBack;
            self.refused(now);
        }
        self.step == Step::GiveBack
    }

    /// The minimized window is being opened while `in_front` has the
    /// focus, with a Windows key held or not. `true` to keep it minimized.
    pub fn refuses_opening(
        &mut self,
        in_front: Option<isize>,
        windows_key: bool,
        now: u64,
    ) -> bool {
        // It took the focus a moment ago, which went back.
        let answers_again = self.gave_back.is_some_and(|(window, at)| {
            now < at + SAME_BLINK && in_front.is_none_or(|in_front| in_front == window)
        });
        // Windows can minimize all windows (Win+D, Win+Home, a shaken title
        // bar) and then opens them again behind the program in front.
        let by_windows = windows_key || self.was_open;
        let behind_front = self.still_there
            && self
                .front
                .is_some_and(|front| in_front == Some(front.window))
            && !by_windows;
        let refuse =
            self.step != Step::Idle || (now < self.ends && (answers_again || behind_front));
        if refuse {
            self.refused(now);
        }
        refuse
    }

    /// The change of focus is over: the window to give the focus back to,
    /// if it was taken.
    pub fn settle(&mut self, now: u64) -> Option<isize> {
        let step = std::mem::take(&mut self.step);
        if step != Step::GiveBack {
            return None;
        }
        let window = self.front?.window;
        self.gave_back = Some((window, now));
        Some(window)
    }

    fn refused(&mut self, now: u64) {
        if self.answers == 0 || now >= self.last_answer + SAME_BLINK {
            self.answers = self.answers.saturating_add(1);
            self.last_answer = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: Front = Front {
        window: 0x100,
        thread: 10,
    };
    const BROWSER: Front = Front {
        window: 0x200,
        thread: 20,
    };
    const TASKBAR: Front = Front {
        window: 0x300,
        thread: 30,
    };
    const OURS: isize = 0x400;
    const START: u64 = 1_000;

    fn guard() -> FlashGuard {
        let mut guard = FlashGuard::default();
        guard.flash(true, START);
        guard.user_is_in(Some(GAME));
        guard
    }

    /// Another program makes the window the one in front.
    fn take_focus(guard: &mut FlashGuard, from: Front, now: u64) -> Option<isize> {
        let asked = guard.app_gets_focus(from.thread, from == TASKBAR, true, now);
        // The window's frame hears of it first, then the window itself.
        let refused = guard.window_gets_focus(now);
        assert_eq!(guard.window_gets_focus(now), refused);
        assert_eq!(asked, refused);
        guard.settle(now)
    }

    /// `SwitchToThisWindow`: the restore comes after the focus went back.
    #[test]
    fn an_opening_that_takes_the_focus_is_undone() {
        let mut guard = guard();
        assert_eq!(take_focus(&mut guard, GAME, START + 50), Some(GAME.window));
        assert!(guard.refuses_opening(Some(GAME.window), false, START + 60));
        assert_eq!(guard.settle(START + 95), None);
    }

    /// The same while the game hasn't noticed yet that it has the focus
    /// again.
    #[test]
    fn an_opening_is_refused_while_the_focus_goes_back() {
        let mut guard = guard();
        assert!(!guard.refuses_opening(None, false, START + 40));
        take_focus(&mut guard, GAME, START + 50);
        assert!(guard.refuses_opening(None, false, START + 60));
        // Windows says so a little later.
        guard.user_is_in(Some(GAME));
        assert!(guard.refuses_opening(None, false, START + 70));
        // Then the user clicks the taskbar button.
        assert_eq!(take_focus(&mut guard, TASKBAR, START + 900), None);
        assert!(!guard.refuses_opening(None, false, START + 900));
    }

    /// A restore by another program before it takes the focus, or without.
    #[test]
    fn an_opening_behind_the_game_is_refused() {
        let mut guard = guard();
        assert!(guard.refuses_opening(Some(GAME.window), false, START + 50));
        assert_eq!(guard.settle(START + 95), None);
    }

    /// A restore while the focus is taken.
    #[test]
    fn an_opening_between_the_messages_is_refused() {
        let mut guard = guard();
        assert!(guard.app_gets_focus(GAME.thread, false, true, START + 50));
        assert!(guard.window_gets_focus(START + 50));
        assert!(guard.refuses_opening(Some(OURS), false, START + 50));
        assert_eq!(guard.settle(START + 95), Some(GAME.window));
    }

    #[test]
    fn the_taskbar_and_alt_tab_open_the_window() {
        let mut guard = guard();
        assert_eq!(take_focus(&mut guard, TASKBAR, START + 50), None);
        assert!(!guard.refuses_opening(Some(OURS), false, START + 50));
        assert!(!guard.refuses_opening(Some(TASKBAR.window), false, START + 50));
    }

    /// Every window of the app hears that the app gets the focus. When the
    /// user clicks another one, it isn't for the minimized one.
    #[test]
    fn another_window_of_the_app_can_take_the_focus() {
        let mut guard = guard();
        assert!(guard.app_gets_focus(GAME.thread, false, true, START + 50));
        assert_eq!(guard.settle(START + 95), None);
        // That window then opens the minimized one.
        assert!(!guard.window_gets_focus(START + 90));
        assert!(!guard.refuses_opening(Some(OURS), false, START + 90));
    }

    #[test]
    fn a_window_that_is_not_minimized_can_take_the_focus() {
        let mut guard = guard();
        assert!(!guard.app_gets_focus(GAME.thread, false, false, START + 50));
        assert!(!guard.window_gets_focus(START + 50));
    }

    #[test]
    fn the_user_goes_to_another_program_during_the_flash() {
        let mut guard = guard();
        guard.user_is_in(Some(BROWSER));
        assert!(guard.refuses_opening(Some(BROWSER.window), false, START + 50));
        assert_eq!(
            take_focus(&mut guard, BROWSER, START + 60),
            Some(BROWSER.window)
        );
    }

    /// A launcher has no window that counts as a program's, and isn't the
    /// shell's either.
    #[test]
    fn a_launcher_opens_the_window() {
        let launcher = Front {
            window: 0x500,
            thread: 50,
        };
        let mut guard = guard();
        guard.user_is_in(None);
        assert_eq!(take_focus(&mut guard, launcher, START + 50), None);
        assert!(!guard.refuses_opening(Some(launcher.window), false, START + 50));
        assert!(!guard.refuses_opening(Some(OURS), false, START + 50));
    }

    /// Windows names another thread than the one of the window in front.
    #[test]
    fn the_focus_goes_back_to_a_store_app() {
        let content = Front {
            window: 0x101,
            thread: 11,
        };
        let mut guard = guard();
        assert_eq!(
            take_focus(&mut guard, content, START + 50),
            Some(GAME.window)
        );
    }

    /// The opener's own window in between doesn't count.
    #[test]
    fn the_focus_goes_back_to_where_it_was_taken() {
        let mut guard = guard();
        assert!(guard.app_gets_focus(GAME.thread, false, true, START + 50));
        assert!(guard.window_gets_focus(START + 50));
        guard.user_is_in(Some(BROWSER));
        assert_eq!(guard.settle(START + 95), Some(GAME.window));
    }

    #[test]
    fn it_ends_with_the_flash() {
        let mut guard = guard();
        let end = START + AFTER_FLASH;
        assert!(guard.refuses_opening(Some(GAME.window), false, end - 1));
        assert!(guard.is_on(end - 1));
        assert!(!guard.is_on(end));
        assert!(!guard.refuses_opening(Some(GAME.window), false, end));
        assert_eq!(take_focus(&mut guard, GAME, end), None);
    }

    /// The flash stops when every blink of it is answered, and starts
    /// again with the next ping.
    #[test]
    fn it_has_enough_when_every_blink_is_answered() {
        let mut guard = guard();
        for blink in 0..3 {
            assert!(!guard.has_enough());
            let now = START + 50 + blink * 1_060;
            // Each of them takes the focus and then restores the window.
            assert_eq!(take_focus(&mut guard, GAME, now), Some(GAME.window));
            assert!(guard.refuses_opening(Some(GAME.window), false, now + 20));
        }
        assert!(guard.has_enough());
        guard.flash(true, START + 9_000);
        assert!(!guard.has_enough());
    }

    /// Another program comes to the front just before, and Windows says so
    /// while the focus goes back to the game.
    #[test]
    fn an_opening_is_refused_while_another_program_pops_up() {
        for popup in [None, Some(BROWSER)] {
            let mut guard = guard();
            assert_eq!(take_focus(&mut guard, GAME, START + 50), Some(GAME.window));
            guard.user_is_in(popup);
            assert!(guard.refuses_opening(Some(GAME.window), false, START + 51));
            assert!(guard.refuses_opening(None, false, START + 51));
        }
        let mut guard = guard();
        guard.user_is_in(None);
        assert_eq!(take_focus(&mut guard, GAME, START + 50), Some(GAME.window));
        assert!(guard.refuses_opening(Some(GAME.window), false, START + 51));
    }

    /// The app was too busy to handle one after the other.
    #[test]
    fn a_click_before_the_focus_went_back_opens_the_window() {
        let mut guard = guard();
        assert!(guard.app_gets_focus(GAME.thread, false, true, START + 50));
        assert!(guard.window_gets_focus(START + 50));
        assert!(!guard.app_gets_focus(TASKBAR.thread, true, true, START + 90));
        assert!(!guard.window_gets_focus(START + 90));
        assert!(!guard.refuses_opening(Some(OURS), false, START + 90));
        assert_eq!(guard.settle(START + 95), None);
    }

    /// Win+Home or Win+D twice, with this window opened last.
    #[test]
    fn windows_opens_all_windows_again() {
        let mut guard = guard();
        assert!(!guard.refuses_opening(Some(GAME.window), true, START + 50));
        guard.user_is_in(None);
        assert!(!guard.refuses_opening(Some(GAME.window), false, START + 50));

        // Another ping comes between the two.
        let mut guard = FlashGuard::default();
        guard.user_is_in(Some(GAME));
        guard.flash(false, START);
        guard.flash(true, START + 2_000);
        assert!(!guard.refuses_opening(Some(GAME.window), false, START + 2_050));
        // Something that takes the focus is still refused.
        let taken = take_focus(&mut guard, GAME, START + 2_100);
        assert_eq!(taken, Some(GAME.window));
        assert!(guard.refuses_opening(Some(GAME.window), false, START + 2_110));
        assert!(guard.refuses_opening(None, false, START + 2_110));
    }

    /// Another ping in the middle of it.
    #[test]
    fn a_flash_while_the_focus_goes_back_keeps_the_way_back() {
        let mut guard = guard();
        let late = START + AFTER_FLASH - 1;
        assert!(guard.app_gets_focus(GAME.thread, false, true, late));
        assert!(guard.window_gets_focus(late));
        guard.flash(true, late);
        assert_eq!(guard.settle(START + 95), Some(GAME.window));
        assert!(guard.is_on(late + AFTER_FLASH - 1));
    }

    #[test]
    fn a_flash_on_the_desktop_guards_the_game_opened_next() {
        let mut guard = FlashGuard::default();
        guard.flash(true, START);
        assert_eq!(take_focus(&mut guard, TASKBAR, START + 10), None);
        guard.user_is_in(Some(GAME));
        assert_eq!(take_focus(&mut guard, GAME, START + 50), Some(GAME.window));
    }
}
