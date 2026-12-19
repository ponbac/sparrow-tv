//! Logical focus movement in the television Now grid.

use crate::{
    BoardView,
    board_focus::{DownSteps, RowMove},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// A Channel or the retained retry control. Quality Variants are chosen in the player.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum NowFocus {
    Channel(usize),
    Retry,
}

impl NowFocus {
    pub fn family(self) -> Option<usize> {
        match self {
            Self::Channel(family) => Some(family),
            Self::Retry => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NowMove {
    Stay,
    Focus(NowFocus),
    ToGroupLane,
    /// Request the continuation and keep the current focus while it loads.
    LoadMore,
}

#[derive(Default)]
pub struct NowNavigation {
    down: DownSteps<NowFocus, ()>,
}

impl NowNavigation {
    /// Moves over loaded families by index, independent of the rendered viewport.
    pub fn press(&mut self, focus: NowFocus, direction: Direction, board: BoardView) -> NowMove {
        if direction != Direction::Down {
            self.down.clear();
        }
        let Some(family) = focus.family() else {
            self.down.clear();
            return match (direction, board.families.checked_sub(1)) {
                (Direction::Up, Some(last)) => NowMove::Focus(NowFocus::Channel(last)),
                (Direction::Up, None) => NowMove::ToGroupLane,
                _ => NowMove::Stay,
            };
        };
        if family >= board.families {
            self.down.clear();
            return NowMove::Stay;
        }

        let columns = board.columns.max(1);
        let column = family % columns;
        match direction {
            Direction::Up if family < columns => NowMove::ToGroupLane,
            Direction::Up => NowMove::Focus(NowFocus::Channel(family - columns)),
            Direction::Left if column > 0 => NowMove::Focus(NowFocus::Channel(family - 1)),
            Direction::Right if column + 1 < columns && family + 1 < board.families => {
                NowMove::Focus(NowFocus::Channel(family + 1))
            }
            Direction::Left | Direction::Right => NowMove::Stay,
            Direction::Down => movement(self.down.down(focus, family, (), board)),
        }
    }

    /// Rechecks a deferred Down after a page or availability change.
    pub fn settle(&mut self, focus: Option<NowFocus>, board: BoardView) -> NowMove {
        movement(self.down.settle(focus, board))
    }

    /// Restores board focus after the previously focused control was replaced.
    pub fn recover(&mut self, board: BoardView) -> NowMove {
        self.down.clear();
        movement(board.fallback())
    }
}

fn movement(destination: RowMove<()>) -> NowMove {
    match destination {
        RowMove::Stay => NowMove::Stay,
        RowMove::Focus(family, ()) => NowMove::Focus(NowFocus::Channel(family)),
        RowMove::Retry => NowMove::Focus(NowFocus::Retry),
        RowMove::LoadMore => NowMove::LoadMore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PageStatus;

    fn board(families: usize, page: PageStatus) -> BoardView {
        grid(families, page, 3)
    }

    fn grid(families: usize, page: PageStatus, columns: usize) -> BoardView {
        BoardView {
            selection: 0,
            families,
            page,
            columns,
        }
    }

    #[test]
    fn arrows_use_grid_columns_and_fall_back_to_the_last_cell_of_a_partial_line() {
        let mut navigation = NowNavigation::default();
        assert_eq!(
            navigation.press(
                NowFocus::Channel(2),
                Direction::Right,
                board(4, PageStatus::Complete),
            ),
            NowMove::Stay,
        );
        assert_eq!(
            navigation.press(
                NowFocus::Channel(2),
                Direction::Down,
                board(4, PageStatus::Complete),
            ),
            NowMove::Focus(NowFocus::Channel(3)),
        );
        assert_eq!(
            navigation.press(
                NowFocus::Channel(3),
                Direction::Left,
                board(4, PageStatus::Complete),
            ),
            NowMove::Stay,
        );
        assert_eq!(
            navigation.press(
                NowFocus::Channel(3),
                Direction::Up,
                board(4, PageStatus::Complete)
            ),
            NowMove::Focus(NowFocus::Channel(0)),
        );
        assert_eq!(
            navigation.press(
                NowFocus::Channel(0),
                Direction::Up,
                board(4, PageStatus::Complete)
            ),
            NowMove::ToGroupLane,
        );
    }

    #[test]
    fn desktop_columns_set_the_line_length() {
        let mut navigation = NowNavigation::default();
        for columns in [1, 2, 4, 6] {
            let board = grid(13, PageStatus::Complete, columns);
            let mut press = |focus, direction| navigation.press(focus, direction, board);
            assert_eq!(
                press(NowFocus::Channel(0), Direction::Down),
                NowMove::Focus(NowFocus::Channel(columns)),
            );
            assert_eq!(
                press(NowFocus::Channel(columns), Direction::Up),
                NowMove::Focus(NowFocus::Channel(0)),
            );
            let last_in_line = columns - 1;
            assert_eq!(
                press(NowFocus::Channel(last_in_line), Direction::Right),
                NowMove::Stay,
            );
            assert_eq!(
                press(NowFocus::Channel(last_in_line), Direction::Up),
                NowMove::ToGroupLane,
            );
        }
    }

    #[test]
    fn left_and_right_move_one_channel_per_press() {
        let mut navigation = NowNavigation::default();
        let board = board(4, PageStatus::Complete);
        let mut press =
            |family, direction| navigation.press(NowFocus::Channel(family), direction, board);
        for family in 0..2 {
            assert_eq!(
                press(family, Direction::Right),
                NowMove::Focus(NowFocus::Channel(family + 1)),
            );
            assert_eq!(
                press(family + 1, Direction::Left),
                NowMove::Focus(NowFocus::Channel(family)),
            );
        }
    }

    #[test]
    fn deferred_down_continues_through_a_page_that_only_adds_variants() {
        let mut navigation = NowNavigation::default();
        let origin = NowFocus::Channel(1);
        assert_eq!(
            navigation.press(origin, Direction::Down, board(4, PageStatus::Ready)),
            NowMove::LoadMore
        );
        assert_eq!(
            navigation.settle(Some(origin), board(4, PageStatus::Loading)),
            NowMove::Stay
        );
        assert_eq!(
            navigation.settle(Some(origin), board(4, PageStatus::Ready)),
            NowMove::LoadMore
        );
        assert_eq!(
            navigation.settle(Some(origin), board(5, PageStatus::Ready)),
            NowMove::Focus(NowFocus::Channel(4))
        );
        assert_eq!(
            navigation.settle(Some(origin), board(5, PageStatus::Ready)),
            NowMove::Stay
        );
    }

    #[test]
    fn held_down_is_capped_at_eight_unshown_steps() {
        let mut navigation = NowNavigation::default();
        let origin = NowFocus::Channel(1);
        for _ in 0..30 {
            assert_eq!(
                navigation.press(origin, Direction::Down, board(3, PageStatus::Loading)),
                NowMove::Stay
            );
        }
        assert_eq!(
            navigation.settle(Some(origin), board(26, PageStatus::Ready)),
            NowMove::Focus(NowFocus::Channel(25))
        );
    }

    #[test]
    fn final_page_resolves_deferred_down_or_moves_focus_to_retry_on_failure() {
        let mut navigation = NowNavigation::default();
        let origin = NowFocus::Channel(2);
        navigation.press(origin, Direction::Down, board(3, PageStatus::Loading));
        assert_eq!(
            navigation.settle(Some(origin), board(4, PageStatus::Complete)),
            NowMove::Focus(NowFocus::Channel(3))
        );
        navigation.press(origin, Direction::Down, board(3, PageStatus::Loading));
        assert_eq!(
            navigation.settle(Some(origin), board(3, PageStatus::Failed)),
            NowMove::Focus(NowFocus::Retry)
        );
        assert_eq!(
            navigation.press(origin, Direction::Down, board(4, PageStatus::Failed)),
            NowMove::Focus(NowFocus::Channel(3))
        );
        assert_eq!(
            navigation.press(origin, Direction::Down, board(3, PageStatus::Failed)),
            NowMove::Focus(NowFocus::Retry)
        );
    }

    #[test]
    fn page_arrival_cannot_steal_focus_after_navigation_changes() {
        let mut navigation = NowNavigation::default();
        let origin = NowFocus::Channel(1);
        navigation.press(origin, Direction::Down, board(3, PageStatus::Loading));
        assert_eq!(
            navigation.settle(Some(NowFocus::Channel(0)), board(6, PageStatus::Complete)),
            NowMove::Stay
        );
        assert_eq!(
            navigation.settle(Some(origin), board(6, PageStatus::Complete)),
            NowMove::Stay
        );

        navigation.press(origin, Direction::Down, board(3, PageStatus::Loading));
        assert_eq!(
            navigation.press(origin, Direction::Up, board(3, PageStatus::Loading)),
            NowMove::ToGroupLane
        );
        assert_eq!(
            navigation.settle(Some(origin), board(6, PageStatus::Complete)),
            NowMove::Stay
        );
    }

    #[test]
    fn selection_replacement_discards_old_motion_and_can_restore_board_focus() {
        let mut navigation = NowNavigation::default();
        let origin = NowFocus::Channel(0);
        assert_eq!(
            navigation.press(origin, Direction::Down, board(3, PageStatus::Ready)),
            NowMove::LoadMore,
        );
        let replacement = BoardView {
            selection: 1,
            ..board(6, PageStatus::Complete)
        };
        assert_eq!(navigation.settle(Some(origin), replacement), NowMove::Stay);
        assert_eq!(navigation.recover(replacement), NowMove::Focus(origin));
        assert_eq!(
            navigation.recover(board(0, PageStatus::Failed)),
            NowMove::Focus(NowFocus::Retry),
        );
        assert_eq!(
            navigation.press(NowFocus::Retry, Direction::Up, board(0, PageStatus::Failed)),
            NowMove::ToGroupLane,
        );
        assert_eq!(
            navigation.press(NowFocus::Retry, Direction::Up, board(4, PageStatus::Failed)),
            NowMove::Focus(NowFocus::Channel(3)),
        );
    }
}
