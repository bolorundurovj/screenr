import {TestBed} from '@angular/core/testing';
import {Router} from '@angular/router';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {SettingsComponent} from './settings';
import {SettingsService} from '../../core/settings.service';
import {ToastService} from '../../core/toast.service';
import {Settings} from '../../core/models';

function create() {
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
        providers: [
            {
                provide: SettingsService,
                useValue: {
                    settings: () => null,
                    loaded: () => true,
                    systemAudioSupported: () => true,
                    save: vi.fn(),
                },
            },
            {provide: ToastService, useValue: {show: vi.fn()}},
            {provide: Router, useValue: {navigate: vi.fn()}},
        ],
    });
    const component = TestBed.runInInjectionContext(() => new SettingsComponent());
    component.draft.set({shortcut: 'Ctrl+Shift+R'} as Settings);
    return component;
}

function press(
    code: string,
    mods: Partial<Pick<KeyboardEvent, 'ctrlKey' | 'altKey' | 'metaKey' | 'shiftKey'>> = {},
) {
    return new KeyboardEvent('keydown', {code, cancelable: true, ...mods});
}

describe('Settings shortcut recorder', () => {
    let settings: SettingsComponent;

    beforeEach(() => {
        settings = create();
    });

    it('ignores keys until recording starts', () => {
        settings.onShortcutKeydown(press('KeyK', {ctrlKey: true, altKey: true}));
        expect(settings.draft()?.shortcut).toBe('Ctrl+Shift+R');
    });

    it('stores the pressed combination and stops recording', () => {
        settings.startShortcutRecording();
        settings.onShortcutKeydown(press('ControlLeft', {ctrlKey: true}));
        expect(settings.recordingShortcut()).toBe(true);

        const event = press('KeyK', {ctrlKey: true, altKey: true});
        settings.onShortcutKeydown(event);

        expect(event.defaultPrevented).toBe(true);
        expect(settings.draft()?.shortcut).toBe('Ctrl+Alt+K');
        expect(settings.recordingShortcut()).toBe(false);
    });

    it('explains why a bare key is refused and keeps recording', () => {
        settings.startShortcutRecording();
        settings.onShortcutKeydown(press('KeyK'));

        expect(settings.shortcutError()).toBeTruthy();
        expect(settings.recordingShortcut()).toBe(true);
        expect(settings.draft()?.shortcut).toBe('Ctrl+Shift+R');
    });

    it('cancels on Escape without changing the shortcut', () => {
        settings.startShortcutRecording();
        settings.onShortcutKeydown(press('Escape'));

        expect(settings.recordingShortcut()).toBe(false);
        expect(settings.draft()?.shortcut).toBe('Ctrl+Shift+R');
    });
});
