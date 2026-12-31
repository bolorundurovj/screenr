export type DrawTool = 'pen' | 'highlighter';
export type DrawAction = 'undo' | 'clear';

/**
 * Window captures read the window's own pixels, so strokes on top of it would
 * never reach the file.
 */
export type DrawAvailability = 'off' | 'ready' | 'windowTake' | 'noDisplay';

/** Mirrors `DrawState` in overlay.rs; the backend owns it. */
export interface DrawState {
    availability: DrawAvailability;
    enabled: boolean;
    tool: DrawTool;
    fade: boolean;
}

export const IDLE_DRAW_STATE: DrawState = {
    availability: 'off',
    enabled: false,
    tool: 'pen',
    fade: false,
};

export interface Point {
    x: number;
    y: number;
}

export interface Stroke {
    tool: DrawTool;
    color: string;
    points: Point[];
    finishedAt: number | null;
}

export interface StrokeStyle {
    width: number;
    alpha: number;
}

export const FADE_DELAY_MS = 3000;
export const FADE_DURATION_MS = 1000;

export function strokeStyle(tool: DrawTool): StrokeStyle {
    return tool === 'highlighter' ? {width: 18, alpha: 0.35} : {width: 4, alpha: 1};
}

export function strokeOpacity(stroke: Stroke, now: number, fade: boolean): number {
    if (!fade || stroke.finishedAt === null) {
        return 1;
    }
    const fading = now - stroke.finishedAt - FADE_DELAY_MS;
    if (fading <= 0) {
        return 1;
    }
    return Math.max(0, 1 - fading / FADE_DURATION_MS);
}

export function visibleStrokes(strokes: Stroke[], now: number, fade: boolean): Stroke[] {
    return strokes.filter((stroke) => strokeOpacity(stroke, now, fade) > 0);
}
