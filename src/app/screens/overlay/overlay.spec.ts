import {signal} from '@angular/core';
import {TestBed} from '@angular/core/testing';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {Overlay} from './overlay';
import {RecordingService} from '../../core/recording.service';
import {SettingsService} from '../../core/settings.service';
import {TauriService} from '../../core/tauri.service';
import {ThemeService} from '../../core/theme.service';
import {DrawState, IDLE_DRAW_STATE} from '../draw/strokes';

describe('Overlay', () => {
    let isDark: ReturnType<typeof signal<boolean>>;
    let settings: ReturnType<typeof signal<{overlayFollowsTheme: boolean} | null>>;
    let tauri: {invoke: ReturnType<typeof vi.fn>; listen: ReturnType<typeof vi.fn>};
    let drawState: DrawState;

    beforeEach(() => {
        isDark = signal(false);
        settings = signal<{overlayFollowsTheme: boolean} | null>({overlayFollowsTheme: true});
        drawState = IDLE_DRAW_STATE;
        tauri = {
            invoke: vi.fn((cmd: string, args?: Partial<DrawState>) =>
                Promise.resolve(cmd === 'set_draw_state' ? {...drawState, ...args} : drawState),
            ),
            listen: vi.fn(() => Promise.resolve(() => undefined)),
        };

        TestBed.resetTestingModule();
        TestBed.configureTestingModule({
            providers: [
                {
                    provide: RecordingService,
                    useValue: {
                        state: signal({isRecording: true, isPaused: false, elapsedSecs: 5}),
                        countdown: signal<number | null>(null),
                        pause: vi.fn(),
                        resume: vi.fn(),
                        stop: vi.fn(),
                    },
                },
                {provide: SettingsService, useValue: {settings}},
                {provide: ThemeService, useValue: {isDark}},
                {provide: TauriService, useValue: tauri},
            ],
        });
    });

    async function render(draw: Partial<DrawState> = {}) {
        drawState = {...IDLE_DRAW_STATE, ...draw};
        const fixture = TestBed.createComponent(Overlay);
        await fixture.whenStable();
        fixture.detectChanges();
        return fixture;
    }

    function toolbar(fixture: Awaited<ReturnType<typeof render>>): HTMLElement {
        return fixture.nativeElement.querySelector('[role="toolbar"]');
    }

    function button(fixture: Awaited<ReturnType<typeof render>>, id: string): HTMLButtonElement | null {
        return fixture.nativeElement.querySelector(`[data-testid="${id}"]`);
    }

    describe('theme', () => {
        it('uses the light bar when following a light theme', async () => {
            const fixture = await render();
            expect(fixture.componentInstance.light()).toBe(true);
            expect(toolbar(fixture).className).toContain('bg-[rgba(250,251,252,0.9)]');
        });

        it('stays dark when following a dark theme', async () => {
            isDark.set(true);
            const fixture = await render();
            expect(fixture.componentInstance.light()).toBe(false);
            expect(toolbar(fixture).className).toContain('bg-[rgba(16,20,24,0.8)]');
        });

        it('stays dark when the setting is off', async () => {
            settings.set({overlayFollowsTheme: false});
            const fixture = await render();
            expect(fixture.componentInstance.light()).toBe(false);
            expect(toolbar(fixture).className).toContain('bg-[rgba(16,20,24,0.8)]');
        });
    });

    describe('drawing', () => {
        it('hides the pen when drawing tools are off', async () => {
            const fixture = await render({availability: 'off'});
            expect(button(fixture, 'pen')).toBeNull();
        });

        it('disables the pen for window takes and says why', async () => {
            const fixture = await render({availability: 'windowTake'});
            const pen = button(fixture, 'pen')!;
            expect(pen.disabled).toBe(true);
            expect(pen.title).toContain('window captures');
        });

        it('turns drawing on from the pen button', async () => {
            const fixture = await render({availability: 'ready'});
            button(fixture, 'pen')!.click();
            await fixture.whenStable();
            fixture.detectChanges();

            expect(tauri.invoke).toHaveBeenCalledWith('set_draw_state', {enabled: true});
            expect(button(fixture, 'highlighter')).not.toBeNull();
            expect(button(fixture, 'undo')).not.toBeNull();
            expect(button(fixture, 'clear')).not.toBeNull();
        });

        it('switches from the highlighter back to the pen without turning drawing off', async () => {
            const fixture = await render({availability: 'ready', enabled: true, tool: 'highlighter'});
            button(fixture, 'pen')!.click();
            expect(tauri.invoke).toHaveBeenCalledWith('set_draw_state', {tool: 'pen', enabled: true});
        });

        it('relays undo and clear to the canvas', async () => {
            const fixture = await render({availability: 'ready', enabled: true});
            button(fixture, 'undo')!.click();
            button(fixture, 'clear')!.click();
            expect(tauri.invoke).toHaveBeenCalledWith('draw_action', {action: 'undo'});
            expect(tauri.invoke).toHaveBeenCalledWith('draw_action', {action: 'clear'});
        });

        it('toggles fading', async () => {
            const fixture = await render({availability: 'ready', enabled: true, fade: false});
            button(fixture, 'fade')!.click();
            expect(tauri.invoke).toHaveBeenCalledWith('set_draw_state', {fade: true});
        });
    });
});
