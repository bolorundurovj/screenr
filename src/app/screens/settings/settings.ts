import {Component, inject, OnDestroy, OnInit, signal} from '@angular/core';
import {FormsModule} from '@angular/forms';
import {Router} from '@angular/router';
import {open} from '@tauri-apps/plugin-dialog';
import {getVersion} from '@tauri-apps/api/app';
import {SettingsService} from '../../core/settings.service';
import {TauriService} from '../../core/tauri.service';
import {ToastService} from '../../core/toast.service';
import {UpdaterService} from '../../core/updater.service';
import {describeError} from '../../core/recording.service';
import {WindowFrame} from '../../shared/window-frame/window-frame';
import {ToggleSwitch} from '../../shared/toggle-switch/toggle-switch';
import {ChipButton} from '../../shared/chip-button/chip-button';
import {Settings, Theme, VideoFormat} from '../../core/models';
import {captureShortcut, shortcutKeys, shortcutRecorderActive} from '../../core/shortcut';

type TabId = 'capture' | 'audio' | 'drawing' | 'ai' | 'output' | 'appearance' | 'about';

@Component({
    selector: 'app-settings',
    imports: [FormsModule, WindowFrame, ToggleSwitch, ChipButton],
    templateUrl: './settings.html',
})
export class SettingsComponent implements OnInit, OnDestroy {
    private settingsService = inject(SettingsService);
    private toast = inject(ToastService);
    private tauri = inject(TauriService);
    readonly router = inject(Router);
    readonly updater = inject(UpdaterService);

    readonly tabs: readonly {id: TabId; label: string}[] = [
        {id: 'capture', label: 'Capture'},
        {id: 'audio', label: 'Audio'},
        {id: 'drawing', label: 'Drawing'},
        {id: 'ai', label: 'AI'},
        {id: 'output', label: 'Output'},
        {id: 'appearance', label: 'Appearance'},
        {id: 'about', label: 'About'},
    ];

    readonly frameRates = [30, 60, 120];
    readonly resolutions = [
        {value: 'source', label: 'Match source'},
        {value: '1080p', label: '1080p'},
        {value: '720p', label: '720p'},
    ] as const;
    readonly formats: readonly {value: VideoFormat; label: string}[] = [
        {value: 'mp4', label: 'MP4 (H.264)'},
        {value: 'webm', label: 'WebM (VP9)'},
        {value: 'mkv', label: 'MKV'},
    ];
    readonly penColors = [
        {value: '#e5484d', label: 'Signal red'},
        {value: '#2f5fd8', label: 'Accent blue'},
        {value: '#f5b912', label: 'Highlight'},
        {value: '#ffffff', label: 'White'},
    ];
    readonly themes: readonly {value: Theme; label: string; note: string}[] = [
        {value: 'light', label: 'Light', note: 'Always light'},
        {value: 'dark', label: 'Dark', note: 'Always dark'},
        {value: 'system', label: 'System', note: 'Follows the OS'},
    ];
    readonly engines = [
        {
            label: 'whisper.cpp',
            endpoint: 'http://127.0.0.1:8080',
            model: 'whisper-1',
            note: 'Local whisper.cpp server (whisper-server). Audio is sent as WAV, so it works without --convert.',
        },
        {
            label: 'Speaches',
            endpoint: 'http://localhost:8000/v1',
            model: 'Systran/faster-whisper-small',
            note: 'Local Speaches (faster-whisper-server). Runs on your machine, audio stays local.',
        },
        {
            label: 'OpenAI-compatible',
            endpoint: 'https://api.openai.com/v1',
            model: 'whisper-1',
            note: 'Any endpoint implementing the OpenAI audio/transcriptions API. Audio leaves this machine.',
        },
    ];

    /** The key itself is never read back from the keychain. */
    readonly hasApiKey = signal(false);
    readonly apiKeyDraft = signal('');
    readonly testing = signal(false);
    readonly testResult = signal<{ok: boolean; message: string} | null>(null);

    /** Reported by Tauri; 'unknown' if the call fails. */
    readonly version = signal('…');

    readonly systemAudioSupported = this.settingsService.systemAudioSupported;

    readonly activeTab = signal<TabId>('capture');
    /** Working copy; committed to the backend on Done. */
    readonly draft = signal<Settings | null>(null);

    async ngOnInit(): Promise<void> {
        if (!this.settingsService.loaded()) {
            await this.settingsService.load();
        }
        const current = this.settingsService.settings();
        if (current) {
            this.draft.set({...current});
        }

        void this.tauri
            .invoke<boolean>('has_transcription_key')
            .then((stored) => this.hasApiKey.set(stored))
            .catch(() => this.hasApiKey.set(false));

        await getVersion()
            .then((version) => this.version.set(version))
            .catch(() => this.version.set('unknown'));
    }

    ngOnDestroy(): void {
        this.recordingShortcut.set(false);
    }

    update<K extends keyof Settings>(key: K, value: Settings[K]): void {
        this.draft.update((draft) => (draft ? {...draft, [key]: value} : draft));
    }

    readonly shortcutKeys = shortcutKeys;
    readonly recordingShortcut = shortcutRecorderActive;
    readonly shortcutError = signal<string | null>(null);

    startShortcutRecording(): void {
        this.shortcutError.set(null);
        this.recordingShortcut.set(true);
    }

    stopShortcutRecording(): void {
        this.recordingShortcut.set(false);
    }

    onShortcutKeydown(event: KeyboardEvent): void {
        if (!this.recordingShortcut()) {
            return;
        }
        // Tab still moves focus so the recorder cannot trap keyboard users.
        if (event.code === 'Tab' && !event.ctrlKey && !event.altKey && !event.metaKey) {
            this.recordingShortcut.set(false);
            return;
        }
        event.preventDefault();
        event.stopPropagation();

        const result = captureShortcut(event);
        switch (result.kind) {
            case 'pending':
                return;
            case 'cancel':
                this.recordingShortcut.set(false);
                return;
            case 'invalid':
                this.shortcutError.set(result.reason);
                return;
            case 'done':
                this.shortcutError.set(null);
                this.update('shortcut', result.shortcut);
                this.recordingShortcut.set(false);
        }
    }

    selectEngine(engine: (typeof this.engines)[number]): void {
        this.draft.update((draft) =>
            draft
                ? {
                      ...draft,
                      aiEngine: engine.label,
                      aiEndpoint: engine.endpoint,
                      aiModel: engine.model,
                  }
                : draft,
        );
    }

    get engineNote(): string {
        const active = this.draft()?.aiEngine;
        return this.engines.find((engine) => engine.label === active)?.note ?? '';
    }

    async chooseFolder(): Promise<void> {
        const selected = await open({
            directory: true,
            multiple: false,
            defaultPath: this.draft()?.saveFolder || undefined,
        });
        if (typeof selected === 'string') {
            this.update('saveFolder', selected);
        }
    }

    async save(): Promise<void> {
        const draft = this.draft();
        if (!draft) {
            return;
        }
        try {
            await this.settingsService.save(draft);
            await this.router.navigate(['/capture']);
        } catch (e) {
            this.toast.show(describeError(e, 'Could not save settings'), 'error');
        }
    }

    async testConnection(): Promise<void> {
        const draft = this.draft();
        if (!draft || this.testing()) {
            return;
        }
        this.testing.set(true);
        this.testResult.set(null);
        try {
            const message = await this.tauri.invoke<string>('test_transcription', {settings: draft});
            this.testResult.set({ok: true, message});
        } catch (e) {
            this.testResult.set({ok: false, message: describeError(e, 'Connection failed')});
        } finally {
            this.testing.set(false);
        }
    }

    async saveApiKey(): Promise<void> {
        await this.writeApiKey(this.apiKeyDraft().trim());
    }

    async clearApiKey(): Promise<void> {
        await this.writeApiKey('');
    }

    private async writeApiKey(key: string): Promise<void> {
        try {
            await this.tauri.invoke('set_transcription_key', {key});
            this.hasApiKey.set(key.length > 0);
            this.apiKeyDraft.set('');
            this.toast.show(key ? 'API key saved to the system keychain' : 'API key removed', 'success');
        } catch (e) {
            this.toast.show(describeError(e, 'Could not update the API key'), 'error');
        }
    }

    notImplemented(): void {
        this.toast.show('Not implemented yet');
    }
}
