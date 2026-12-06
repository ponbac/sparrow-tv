package xyz.ponbac.sparrow.shield;

/**
 * Keeps one form's two raw fields on the Activity's main thread until Save: the Source
 * form's locations, or the Hub form's address and token. Each form has its own draft, so
 * saving one never drops the other's text.
 */
final class SourceDraft {
    static final int SOURCES = 0;
    static final int HUB = 1;
    private static final int HUB_TOKEN = 2 * HUB + 1;
    private static final int BEGUN = 0;
    private static final int BEGIN_REJECTED = 1;
    private static final int SAVE_REJECTED = 2;
    /** A field event that reports an emptied field. Editor events use 0 to 3. */
    static final int CLEARED = 4;

    interface Listener {
        void onStatus(long session, long attempt, int status);
        void onField(long session, long editorGeneration, int field, int event, boolean hasText);
        /** The form's two fields; an empty second field is null. */
        void onSave(long session, long attempt, String first, String second);
    }

    private final TvTextEditor editor;
    /** The form's fields are {@code 2 * form} and {@code 2 * form + 1}, as the Guide numbers them. */
    private final int firstField;
    private final Listener listener;
    private long generation;
    private long lastBeginRequest;
    private Draft draft;

    SourceDraft(TvTextEditor editor, int form, Listener listener) {
        this.editor = editor;
        this.firstField = 2 * form;
        this.listener = listener;
    }

    /** The form a field belongs to: fields {@code 2 * form} and {@code 2 * form + 1} are its own. */
    static int form(int field) {
        return field / 2;
    }

    /** Opens a draft, prefilled with saved locations when the caller passes them. */
    void begin(long session, boolean started, String first, String second) {
        if (session == generation && session > 0) {
            // An active session has already reported Begun. A closed one stays closed.
            return;
        }
        boolean fresh = session > Math.max(generation, lastBeginRequest);
        if (fresh) {
            lastBeginRequest = session;
        }
        if (!started || !fresh) {
            listener.onStatus(session, 0, BEGIN_REJECTED);
            return;
        }
        close(session);
        draft = new Draft();
        draft.text[0] = first == null ? "" : first;
        draft.text[1] = second == null ? "" : second;
        listener.onStatus(session, 0, BEGUN);
    }

    /** {@code secret} hides what is typed. */
    void open(long session, long editorGeneration, int field, int x, int y, int width, int height,
              boolean secret, boolean started) {
        if (dismissed(session)) {
            return;
        }
        Draft current = session == generation ? draft : null;
        if (current == null || !validField(field)) {
            listener.onField(session, editorGeneration, field, TvTextEditor.REJECTED, false);
            return;
        }
        boolean editing = editor.isOpen(current.editorGeneration);
        boolean repositioning = editing && current.editorGeneration == editorGeneration && current.field == field;
        boolean fresh = editorGeneration > current.lastEditorRequest;
        if (fresh) {
            current.lastEditorRequest = editorGeneration;
        }
        if (started && current.pendingSaveAttempt == 0 && (repositioning || (fresh && !editing))
                && editor.open(editorGeneration, secret ? TvTextEditor.SECRET : TvTextEditor.SOURCE_URI,
                    x, y, width, height, current.text[field - firstField],
                    (id, event, text) -> editFinished(current, session, id, field, event, text))) {
            current.editorGeneration = editorGeneration;
            current.field = field;
            return;
        }
        listener.onField(session, editorGeneration, field,
                editor.rejectionEvent(editorGeneration, started), hasText(field, current.text[field - firstField]));
    }

    /** Empties one field. Requests retired by a stop, or older than the last edit, change nothing. */
    void clear(long session, long editorGeneration, int field, boolean started) {
        if (dismissed(session)) {
            return;
        }
        Draft current = session == generation ? draft : null;
        if (current == null || !validField(field)) {
            listener.onField(session, editorGeneration, field, TvTextEditor.REJECTED, false);
            return;
        }
        boolean fresh = editorGeneration > current.lastEditorRequest;
        if (fresh) {
            current.lastEditorRequest = editorGeneration;
        }
        if (started && fresh && !editor.retired(editorGeneration) && current.pendingSaveAttempt == 0
                && !editor.isOpen()) {
            current.text[field - firstField] = "";
            listener.onField(session, editorGeneration, field, CLEARED, false);
            return;
        }
        listener.onField(session, editorGeneration, field,
                editor.rejectionEvent(editorGeneration, started), hasText(field, current.text[field - firstField]));
    }

    private void editFinished(Draft current, long session, long editorGeneration, int field,
                              int event, String text) {
        if (draft != current || current.editorGeneration != editorGeneration) {
            return;
        }
        current.editorGeneration = 0;
        if (event == TvTextEditor.COMMITTED) {
            current.text[field - firstField] = text;
        }
        listener.onField(session, editorGeneration, field, event, hasText(field, current.text[field - firstField]));
    }

    void save(long session, long attempt, boolean started) {
        if (dismissed(session)) {
            return;
        }
        Draft current = session == generation ? draft : null;
        if (current == null) {
            listener.onStatus(session, attempt, SAVE_REJECTED);
            return;
        }
        if (attempt > 0 && (attempt == current.lastSaveAttempt || attempt == current.pendingSaveAttempt)) {
            return;
        }
        boolean fresh = attempt > current.lastSaveAttempt;
        if (fresh) {
            current.lastSaveAttempt = attempt;
        }
        if (!started || !fresh || current.pendingSaveAttempt != 0
                || editor.isOpen(current.editorGeneration)) {
            listener.onStatus(session, attempt, SAVE_REJECTED);
            return;
        }
        current.pendingSaveAttempt = attempt;
        String second = current.text[1];
        listener.onSave(session, attempt, current.text[0], second.isEmpty() ? null : second);
    }

    void finishSave(long session, long attempt, boolean succeeded) {
        if (session != generation || draft == null || attempt <= 0 || attempt != draft.pendingSaveAttempt) {
            return;
        }
        if (succeeded) {
            close(session);
        } else {
            draft.pendingSaveAttempt = 0;
        }
    }

    void close(long session) {
        if (session <= 0 || session < generation) {
            return;
        }
        generation = session;
        if (draft != null) {
            Draft closing = draft;
            draft = null;
            closing.text[0] = "";
            closing.text[1] = "";
            editor.close(closing.editorGeneration);
        }
    }

    private boolean dismissed(long session) {
        return session > 0 && session == generation && draft == null;
    }

    private boolean validField(int field) {
        return field == firstField || field == firstField + 1;
    }

    /**
     * Whether the Guide shows a field as holding text. The Hub token reaches the Hub as typed,
     * so any character counts, as on desktop; a source location is trimmed when saved.
     */
    private static boolean hasText(int field, String text) {
        return field == HUB_TOKEN ? !text.isEmpty() : !text.trim().isEmpty();
    }

    private static final class Draft {
        final String[] text = {"", ""};
        long editorGeneration;
        long lastEditorRequest;
        int field;
        long lastSaveAttempt;
        long pendingSaveAttempt;
    }
}
