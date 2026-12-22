use super::lane;
use rune::{Beat, Easing, El, Sequence, Tx};
use sparrow_core::ChannelGroupFilter;
use sparrow_tv_guide::guide_screen::{GuideMode, GuideScreen, LaneFocus};

/// What the board shows, and where its group sits in the lane.
#[derive(PartialEq)]
pub(crate) struct Shown {
    mode: GuideMode,
    group: Option<ChannelGroupFilter>,
    lane: LaneFocus,
}

impl Shown {
    pub(crate) fn on(screen: &GuideScreen) -> Self {
        Self {
            mode: screen.mode(),
            group: screen.selected_group().cloned(),
            lane: screen.selected_lane(),
        }
    }
}

/// Cards and rows arrive from the side the viewer moved towards, top row first.
#[derive(Default)]
pub(crate) struct Slide {
    last: Option<f64>,
    direction: i8,
    state: State,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    Settled,
    /// Waiting for the new group's rows.
    Waiting,
    Until(f64),
}

const STAGGER: f64 = 0.02;
const LAST_ROW: usize = 5;
const TRAVEL: f64 = 0.36;

impl Slide {
    pub(crate) fn change(&mut self, previous: &Shown, screen: &GuideScreen, tx: &mut Tx) {
        let current = Shown::on(screen);
        if (previous.mode, previous.lane) != (current.mode, current.lane) {
            lane::reveal(screen, current.lane, tx);
        }
        // Reordering or hiding groups can shift the lane under an unchanged board.
        if (previous.mode, &previous.group) == (current.mode, &current.group) {
            // Lists jump to the focus. Only a group change scrolls with its ink.
            tx.instant();
            return;
        }
        let rapid = self
            .last
            .replace(tx.clock())
            .is_some_and(|last| tx.clock() - last < 0.24);
        let forward = if previous.mode == current.mode {
            lane::index(current.lane) >= lane::index(previous.lane)
        } else {
            current.mode == GuideMode::Timeline
        };
        self.direction = if rapid || tx.key_repeat() {
            0
        } else if forward {
            1
        } else {
            -1
        };
        self.state = if self.direction == 0 {
            State::Settled
        } else {
            State::Waiting
        };
    }

    /// Whether the last group change was one unhurried step.
    pub(super) fn glides(&self) -> bool {
        self.direction != 0
    }

    pub(crate) fn is_settled(&self) -> bool {
        self.state == State::Settled
    }

    pub(crate) fn poll(&mut self, rows: bool, clock: f64, tx: &mut Tx) {
        if self.state == State::Waiting && rows {
            self.state = State::Until(clock + TRAVEL + LAST_ROW as f64 * STAGGER);
        }
        if let State::Until(end) = self.state {
            if clock >= end {
                self.state = State::Settled;
            } else {
                tx.wake_at(end);
            }
        }
    }

    /// Applies the horizontal group-slide entrance to a tight row container `[0, y, w, h]`.
    /// When settled, returns `item` directly with no wrapper or offscreen layer.
    pub(super) fn row_item(&self, key: &str, row: usize, item: El) -> El {
        if self.state == State::Settled {
            return item;
        }
        const OUT: Easing = Easing::cubic(0.22, 1., 0.36, 1.);
        const LEFT: &[Beat] = &[
            Beat::new(0.).translate(-42., 0.).opacity(0.25),
            Beat::new(TRAVEL).easing(OUT),
        ];
        const RIGHT: &[Beat] = &[
            Beat::new(0.).translate(42., 0.).opacity(0.25),
            Beat::new(TRAVEL).easing(OUT),
        ];
        item.key(format!("{key}-{:?}", self.last)).sequence(
            Sequence::new(if self.direction > 0 { RIGHT } else { LEFT })
                .delay(row.min(LAST_ROW) as f64 * STAGGER),
        )
    }
}
