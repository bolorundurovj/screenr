import {signal} from '@angular/core';
import {TestBed} from '@angular/core/testing';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {Draw} from './draw';
import {TauriService} from '../../core/tauri.service';
import {SettingsService} from '../../core/settings.service';
import {
    DrawState,
    FADE_DELAY_MS,
    FADE_DURATION_MS,
    IDLE_DRAW_STATE,
    Stroke,
    strokeOpacity,
    strokeStyle,
    visibleStrokes,
} from './strokes';

function stroke(over: Partial<Stroke> = {}): Stroke {
    return {tool: 'pen', color: '#e5484d', points: [{x: 0, y: 0}], finishedAt: 0, ...over};
}

describe('strokes', () => {
    it('makes the highlighter wide and translucent', () => {
        expect(strokeStyle('highlighter').width).toBeGreaterThan(strokeStyle('pen').width);
        expect(strokeStyle('highlighter').alpha).toBeLessThan(1);
        expect(strokeStyle('pen').alpha).toBe(1);
    });

    it('keeps strokes when fading is off', () => {
        expect(strokeOpacity(stroke(), 1_000_000, false)).toBe(1);
    });

    it('keeps a stroke in progress', () => {
        expect(strokeOpacity(stroke({finishedAt: null}), 1_000_000, true)).toBe(1);
    });

    it('fades a finished stroke after the delay', () => {
        expect(strokeOpacity(stroke(), FADE_DELAY_MS, true)).toBe(1);
        expect(strokeOpacity(stroke(), FADE_DELAY_MS + FADE_DURATION_MS / 2, true)).toBeCloseTo(0.5);
        expect(strokeOpacity(stroke(), FADE_DELAY_MS + FADE_DURATION_MS, true)).toBe(0);
    });

    it('drops fully faded strokes', () => {
        const old = stroke({finishedAt: 0});
        const fresh = stroke({finishedAt: FADE_DELAY_MS + FADE_DURATION_MS});
        expect(visibleStrokes([old, fresh], FADE_DELAY_MS + FADE_DURATION_MS, true)).toEqual([fresh]);
        expect(visibleStrokes([old, fresh], FADE_DELAY_MS + FADE_DURATION_MS, false)).toHaveLength(2);
    });
});

describe('Draw', () => {
    let tauri: {invoke: ReturnType<typeof vi.fn>; listen: ReturnType<typeof vi.fn>};
    let handlers: Record<string, (event: {payload: unknown}) => void>;

    beforeEach(() => {
        handlers = {};
        tauri = {
            invoke: vi.fn(() => Promise.resolve(IDLE_DRAW_STATE)),
            listen: vi.fn((event: string, handler: (event: {payload: unknown}) => void) => {
                handlers[event] = handler;
                return Promise.resolve(() => undefined);
            }),
        };
        TestBed.resetTestingModule();
        TestBed.configureTestingModule({
            providers: [
                {provide: TauriService, useValue: tauri},
                {provide: SettingsService, useValue: {settings: signal({penColor: '#2f5fd8'})}},
            ],
        });
    });

    function create(state: Partial<DrawState> = {}): Draw {
        const draw = TestBed.runInInjectionContext(() => new Draw());
        handlers['draw_state']({payload: {...IDLE_DRAW_STATE, availability: 'ready', ...state}});
        return draw;
    }

    function pointer(x: number, y: number, button = 0): PointerEvent {
        return {clientX: x, clientY: y, button, pointerId: 1, target: null} as unknown as PointerEvent;
    }

    function drawLine(draw: Draw): void {
        draw.onPointerDown(pointer(0, 0));
        draw.onPointerMove(pointer(10, 10));
        draw.onPointerUp();
    }

    it('ignores the pointer while drawing is off', () => {
        const draw = create({enabled: false});
        drawLine(draw);
        expect(draw.strokes).toHaveLength(0);
    });

    it('records strokes with the pen colour and tool', () => {
        const draw = create({enabled: true, tool: 'highlighter'});
        drawLine(draw);
        expect(draw.strokes).toHaveLength(1);
        expect(draw.strokes[0].color).toBe('#2f5fd8');
        expect(draw.strokes[0].tool).toBe('highlighter');
        expect(draw.strokes[0].points).toEqual([
            {x: 0, y: 0},
            {x: 10, y: 10},
        ]);
        expect(draw.strokes[0].finishedAt).not.toBeNull();
    });

    it('undoes the last stroke and clears all strokes', () => {
        const draw = create({enabled: true});
        drawLine(draw);
        drawLine(draw);

        handlers['draw_action']({payload: 'undo'});
        expect(draw.strokes).toHaveLength(1);

        drawLine(draw);
        handlers['draw_action']({payload: 'clear'});
        expect(draw.strokes).toHaveLength(0);
    });

    it('turns drawing off on Escape', () => {
        const draw = create({enabled: true});
        draw.onKeydown(new KeyboardEvent('keydown', {key: 'Escape'}));
        expect(tauri.invoke).toHaveBeenCalledWith('set_draw_state', {enabled: false});
    });

    it('leaves Escape alone while drawing is off', () => {
        const draw = create({enabled: false});
        draw.onKeydown(new KeyboardEvent('keydown', {key: 'Escape'}));
        expect(tauri.invoke).not.toHaveBeenCalledWith('set_draw_state', expect.anything());
    });
});
