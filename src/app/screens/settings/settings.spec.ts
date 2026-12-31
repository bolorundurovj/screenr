import {TestBed} from '@angular/core/testing';
import {Router} from '@angular/router';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {SettingsComponent} from './settings';
import {SettingsService} from '../../core/settings.service';
import {ToastService} from '../../core/toast.service';
import {UpdaterService} from '../../core/updater.service';
import {TauriService} from '../../core/tauri.service';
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
            {provide: UpdaterService, useValue: {}},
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

describe('Settings transcription', () => {
    function withTauri(invoke: ReturnType<typeof vi.fn>) {
        TestBed.resetTestingModule();
        TestBed.configureTestingModule({
            providers: [
                {
                    provide: SettingsService,
                    useValue: {settings: () => null, loaded: () => true, save: vi.fn()},
                },
                {provide: ToastService, useValue: {show: vi.fn()}},
                {provide: UpdaterService, useValue: {}},
                {provide: Router, useValue: {navigate: vi.fn()}},
                {provide: TauriService, useValue: {invoke}},
            ],
        });
        const component = TestBed.runInInjectionContext(() => new SettingsComponent());
        component.draft.set({aiEngine: 'Speaches', aiEndpoint: 'http://localhost:8000/v1'} as Settings);
        return component;
    }

    it('offers only engines that serve the transcription API', () => {
        const labels = withTauri(vi.fn()).engines.map((engine) => engine.label);
        expect(labels).toEqual(['whisper.cpp', 'Speaches', 'OpenAI-compatible']);
    });

    it('tests the unsaved draft and shows the reply', async () => {
        const invoke = vi.fn().mockResolvedValue('Connected (HTTP 200)');
        const settings = withTauri(invoke);

        await settings.testConnection();

        expect(invoke).toHaveBeenCalledWith('test_transcription', {settings: settings.draft()});
        expect(settings.testResult()).toEqual({ok: true, message: 'Connected (HTTP 200)'});
        expect(settings.testing()).toBe(false);
    });

    it('shows a failed test as an error', async () => {
        const settings = withTauri(vi.fn().mockRejectedValue('Transcription failed with HTTP 401'));

        await settings.testConnection();

        expect(settings.testResult()).toEqual({ok: false, message: 'Transcription failed with HTTP 401'});
    });

    it('stores the API key through the keychain command, not settings', async () => {
        const invoke = vi.fn().mockResolvedValue(undefined);
        const settings = withTauri(invoke);
        settings.apiKeyDraft.set(' sk-test ');

        await settings.saveApiKey();

        expect(invoke).toHaveBeenCalledWith('set_transcription_key', {key: 'sk-test'});
        expect(settings.hasApiKey()).toBe(true);
        expect(settings.apiKeyDraft()).toBe('');
        expect(settings.draft()).not.toHaveProperty('apiKey');
    });
});
