//! Holding on to a text selection while the list of messages it is in
//! changes.
//!
//! A selection's ends are places in two messages. Chatterino knows those by
//! their index: a message replaced in place keeps it, and one that leaves at
//! the top moves all the others up (`Selection::shiftMessageIndex`). Views
//! here know messages by their numbers, and a new message has a new one.

use crate::Channel;

/// The rows of a selection's two ends in the list a view shows. An end
/// without one left at the top, and all from the first row that can leave is
/// selected.
pub type EndRows = [Option<usize>; 2];

/// Finds the ends of a selection after the list changed: `ends` are the
/// numbers of their messages, and `before` the rows they had. `row` finds a
/// message in the list as it is now, and `channel` is the one the messages
/// are from. An end whose message was replaced goes on to the new one. The
/// first `fixed` rows never leave, like the start of a thread.
///
/// Returns `None` if the selection is over: nothing of it is left, or an end
/// is gone from between messages that stay. It was removed or is hidden now,
/// and where it was isn't known any more.
pub fn follow_ends(
    ends: &mut [u64; 2],
    before: EndRows,
    row: impl Fn(u64) -> Option<usize>,
    channel: Option<&Channel>,
    fixed: usize,
) -> Option<EndRows> {
    let rows = ends.each_mut().map(|seq| {
        row(*seq).or_else(|| {
            *seq = channel?.replacement_of(*seq)?;
            row(*seq)
        })
    });
    let (gone, other, rest) = match rows {
        [Some(_), Some(_)] => return Some(rows),
        [None, None] => return None,
        [None, Some(rest)] => (0, 1, rest),
        [Some(rest), None] => (1, 0, rest),
    };
    let at_the_top = match (before[gone], before[other]) {
        (None, _) => true,
        // Whatever left at the top took all above it along: only what was
        // between the ends can be above the other one now.
        (Some(end), Some(other)) => end >= fixed && other > end && rest < fixed + other - end,
        (Some(_), None) => false,
    };
    at_the_top.then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Follows the ends from the list `from` to the list `to`.
    fn follow(mut ends: [u64; 2], from: &[u64], to: &[u64], channel: &Channel) -> Option<EndRows> {
        let find = |list: &[u64], seq| list.iter().position(|s| *s == seq);
        let before = ends.map(|seq| find(from, seq));
        let rows = follow_ends(&mut ends, before, |seq| find(to, seq), Some(channel), 0)?;
        // Where they are now is where they were, for the next change.
        let again = ends.map(|seq| find(to, seq));
        assert_eq!(rows, again);
        Some(rows)
    }

    #[test]
    fn an_end_goes_on_to_the_message_in_its_place() {
        let mut c = Channel::new("c");
        // Replaced twice since the last look.
        c.message_removed(3, Some(7));
        c.message_removed(4, None);
        c.message_removed(7, Some(8));
        let list = [1, 2, 3, 5];
        let now = [1, 2, 8, 5];
        assert_eq!(follow([2, 3], &list, &now, &c), Some([Some(1), Some(2)]));
        assert_eq!(follow([3, 2], &list, &now, &c), Some([Some(2), Some(1)]));
        assert_eq!(follow([3, 3], &list, &now, &c), Some([Some(2); 2]));
        assert_eq!(c.replacement_of(3), Some(8));
        assert_eq!(c.replacement_of(2), None);
        assert_eq!(c.replacement_of(4), None);
    }

    #[test]
    fn an_end_that_left_at_the_top_stays_there() {
        let c = Channel::new("c");
        let list = [1, 2, 3, 4, 5];
        for (now, row) in [(&[3, 4, 5, 6][..], 1), (&[4, 5, 6, 7], 0)] {
            assert_eq!(follow([2, 4], &list, now, &c), Some([None, Some(row)]));
            assert_eq!(follow([4, 2], &list, now, &c), Some([Some(row), None]));
        }
        // Whatever comes above it later, such as history.
        let now = [0, 3, 4, 5, 6];
        assert_eq!(follow([2, 4], &[4, 5], &now, &c), Some([None, Some(2)]));
        assert_eq!(follow([2, 4], &list, &[5, 6], &c), None);
    }

    #[test]
    fn a_thread_loses_its_replies_but_not_its_start() {
        let c = Channel::new("c");
        let follow = |before, now: &[u64]| {
            let find = |seq| now.iter().position(|s| *s == seq);
            follow_ends(&mut [2, 4], before, find, Some(&c), 1)
        };
        // The start is 1, and the replies are 2 to 5.
        let before = [Some(1), Some(3)];
        assert_eq!(follow(before, &[1, 3, 4, 5]), Some([None, Some(2)]));
        assert_eq!(follow(before, &[1, 4, 5]), Some([None, Some(1)]));
        assert_eq!(follow(before, &[1, 5]), None);
        assert_eq!(follow(before, &[1, 2, 3, 5]), None);

        // From the start itself: what is left of it would be the part that
        // wasn't selected.
        let follow = |now: &[u64]| {
            let find = |seq| now.iter().position(|s| *s == seq);
            follow_ends(&mut [1, 3], [Some(0), Some(2)], find, Some(&c), 1)
        };
        assert_eq!(follow(&[1, 3, 4]), Some([Some(0), Some(1)]));
        assert_eq!(follow(&[1, 4]), None);
    }

    #[test]
    fn a_selection_ends_with_an_end_that_is_hidden() {
        let c = Channel::new("c");
        let list = [1, 2, 3, 4, 5];
        for gone in [2, 4] {
            let now: Vec<u64> = list.into_iter().filter(|s| *s != gone).collect();
            assert_eq!(follow([2, 4], &list, &now, &c), None, "{gone}");
            assert_eq!(follow([4, 2], &list, &now, &c), None, "{gone}");
        }
        // Nothing else is above the other end: the same as from the top.
        let now = [2, 3, 4, 5];
        assert_eq!(follow([1, 3], &list, &now, &c), Some([None, Some(1)]));
        // The lower one, with the upper one gone before.
        assert_eq!(follow([9, 2], &list, &[1, 3], &c), None);
    }
}
