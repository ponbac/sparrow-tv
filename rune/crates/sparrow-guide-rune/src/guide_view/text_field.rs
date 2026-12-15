use super::{Layout, MUTE, SAIRA};
use rune::{El, Family, TextEdit, TextStyle, text_input};

impl Layout {
    /// Bind with `.on_edit(...)`. Use `TextEdit::new("").secure()` for addresses
    /// so the model and every view snapshot are protected from the first edit.
    pub fn text_field(
        self,
        edit: &TextEdit,
        placeholder: &'static str,
        size: f32,
        line: f32,
    ) -> El {
        let style = TextStyle::new(self.px(size), 500.)
            .family(Family::Named(SAIRA))
            .lh(self.px(line));
        text_input(edit, style)
            .single_line()
            .label(placeholder)
            .placeholder(placeholder, self.secondary(MUTE))
            .color(self.guide_text())
            .h(self.px(line))
    }
}
