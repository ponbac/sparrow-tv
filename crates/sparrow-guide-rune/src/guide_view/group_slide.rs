use super::lane;
use rune::{Beat, El, Sequence, Tx};
use sparrow_tv_guide::guide_screen::{GuideMode, GuideScreen, LaneFocus};

#[derive(Default)]
pub(crate) struct Slide {
    last: Option<f64>,
    direction: i8,
}
impl Slide {
    pub(crate) fn change(
        &mut self,
        previous: (GuideMode, LaneFocus),
        screen: &GuideScreen,
        tx: &mut Tx,
    ) {
        let current = (screen.mode(), screen.selected_lane());
        if previous == current {
            return;
        }
        let rapid = self
            .last
            .replace(tx.clock())
            .is_some_and(|last| tx.clock() - last < 0.24);
        let forward = if previous.0 == current.0 {
            lane::index(current.1) >= lane::index(previous.1)
        } else {
            current.0 == GuideMode::Timeline
        };
        self.direction = if rapid || tx.key_repeat() {
            0
        } else if forward {
            1
        } else {
            -1
        };
        if let Some(i) = lane::index(current.1) {
            tx.scroll_into_view(format!("lane-{i}"));
        }
    }

    pub(crate) fn board(&self, board: El) -> El {
        const LEFT: &[Beat] = &[
            Beat::new(0.).translate(-42., 0.).opacity(0.25),
            Beat::new(0.36),
        ];
        const RIGHT: &[Beat] = &[
            Beat::new(0.).translate(42., 0.).opacity(0.25),
            Beat::new(0.36),
        ];
        match self.direction {
            0 => board,
            direction => rune::el()
                .w_full()
                .h_full()
                .child(board)
                .key(format!("slide-{:?}", self.last))
                .sequence(Sequence::new(if direction > 0 { RIGHT } else { LEFT })),
        }
    }
}
