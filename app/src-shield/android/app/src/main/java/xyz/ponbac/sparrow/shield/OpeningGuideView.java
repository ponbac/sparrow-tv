package xyz.ponbac.sparrow.shield;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.view.View;

/** Static counterpart of the first GPUI arrival frame, in the Guide's 1920-wide coordinates. */
final class OpeningGuideView extends View {
    private final Drawable mark;

    OpeningGuideView(Context context) {
        super(context);
        setBackgroundResource(R.color.guide_ink);
        setContentDescription("Zippa");
        mark = context.getDrawable(R.drawable.zippa);
        mark.setBounds(780, -60, 1140, 60);
    }

    @Override
    protected void onDraw(Canvas canvas) {
        float scale = getWidth() / 1920f;
        canvas.translate(0, getHeight() / 2f - 165f * scale);
        canvas.scale(scale, scale);

        mark.draw(canvas);
    }
}
