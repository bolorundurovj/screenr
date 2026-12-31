import {computed, inject, Injectable, signal} from '@angular/core';
import {Router} from '@angular/router';
import {getCurrentWindow} from '@tauri-apps/api/window';
import {TauriService} from './tauri.service';
import {ToastService} from './toast.service';
import {IDLE_RECORDING_STATE, RecordingFinished, RecordingState, VideoSource} from './models';
import {shortcutRecorderActive} from './shortcut';

export type EncoderStatus = 'downloading' | 'ready' | 'failed';

@Injectable({providedIn: 'root'})
export class RecordingService {
    private tauri = inject(TauriService);
    private router = inject(Router);
    private toast = inject(ToastService);

    readonly state = signal<RecordingState>(IDLE_RECORDING_STATE);
    /** 3, 2, 1 before capture starts; null when no countdown is running. */
    readonly countdown = signal<number | null>(null);

    /** The first launch downloads ffmpeg, and recording cannot start before that finishes. */
    readonly encoderStatus = signal<EncoderStatus>('downloading');
    readonly encoderReady = computed(() => this.encoderStatus() === 'ready');

    /**
     * True from the moment a take is requested until it finishes.
     *
     * `state().isRecording` only turns true once the capture loop emits, which
     * is after the countdown, so it cannot guard against a second start.
     */
    private readonly starting = signal(false);
    readonly active = computed(() => this.starting() || this.state().isRecording);

    /**
     * The overlay runs the same bundle, so this service exists in both windows
     * and every event is delivered to both. Only the main window drives
     * navigation and the shortcut.
     */
    private readonly isMainWindow = getCurrentWindow().label === 'main';

    constructor() {
        this.tauri.listen<RecordingState>('recording_state', ({payload}) => {
            this.state.set(payload);
            // Covers a take cancelled during the countdown, which never reaches
            // recording_finished.
            if (!payload.isRecording) {
                this.starting.set(false);
            }
        });

        this.tauri.listen<number>('countdown_tick', ({payload}) =>
            this.countdown.set(payload === 0 ? null : payload),
        );

        this.tauri.listen<RecordingFinished>('recording_finished', ({payload}) => this.onFinished(payload));

        void this.watchEncoder();

        // Non-fatal problems such as a missing microphone: the take still runs.
        this.tauri.listen<string>('recording_warning', ({payload}) => {
            if (this.isMainWindow) {
                this.toast.show(payload, 'error');
            }
        });

        this.tauri.listen<string>('recording_error', ({payload}) => {
            this.reset();
            if (this.isMainWindow) {
                this.toast.show(describeError(payload, 'Recording failed'), 'error');
            }
        });

        if (this.isMainWindow) {
            this.tauri.listen('shortcut_toggle_recording', () => {
                if (!shortcutRecorderActive()) {
                    void this.toggle();
                }
            });
        }
    }

    async retryEncoder(): Promise<void> {
        this.encoderStatus.set('downloading');
        try {
            // A fast retry can emit ready before this returns, so a stale
            // downloading reply must not overwrite it.
            const status = await this.tauri.invoke<EncoderStatus>('retry_encoder_download');
            if (status !== 'downloading') {
                this.encoderStatus.set(status);
            }
        } catch (e) {
            this.encoderStatus.set('failed');
            this.toast.show(describeError(e, 'Could not retry the encoder download'), 'error');
        }
    }

    async start(sources: VideoSource[]): Promise<void> {
        if (sources.length === 0 || this.active()) {
            return;
        }
        this.starting.set(true);
        try {
            // The backend derives the destination from the configured save folder
            // and format, so the frontend never invents a path.
            const sourceIds = sources.map((source) => source.id);
            await this.tauri.invoke<string>('start_recording', {sourceIds});
            // Named so the bar can avoid the displays being recorded.
            await this.tauri.invoke('open_overlay', {sourceIds});
        } catch (e) {
            this.reset();
            this.toast.show(describeError(e, 'Could not start recording'), 'error');
        }
    }

    /**
     * Ctrl+Shift+R. Stops a take in progress, otherwise starts one on the
     * primary display so the shortcut works without visiting the picker.
     */
    async toggle(): Promise<void> {
        if (this.active()) {
            await this.stop();
            return;
        }
        if (!this.encoderReady()) {
            return;
        }

        try {
            const displays = await this.tauri.invoke<VideoSource[]>('get_displays');
            const primary = displays.find((display) => display.isPrimary) ?? displays[0];
            if (!primary) {
                this.toast.show('No display available to record', 'error');
                return;
            }
            await this.start([primary]);
        } catch (e) {
            this.toast.show(describeError(e, 'Could not start recording'), 'error');
        }
    }

    async pause(): Promise<void> {
        await this.tauri.invoke('pause_recording').catch(() => undefined);
    }

    async resume(): Promise<void> {
        await this.tauri.invoke('resume_recording').catch(() => undefined);
    }

    async stop(): Promise<void> {
        await this.tauri.invoke('stop_recording').catch(() => undefined);
    }

    private async onFinished(finished: RecordingFinished): Promise<void> {
        this.reset();
        if (!this.isMainWindow) {
            return;
        }

        await this.tauri.invoke('close_overlay').catch(() => undefined);
        // Not awaited: the take is already saved, so subtitles can finish later.
        void this.tauri.invoke('auto_transcribe', {path: finished.path}).catch(() => undefined);
        await this.router.navigate(['/review'], {
            queryParams: {path: finished.path},
        });

        if (fellShortOfTarget(finished.achievedFps, finished.targetFps)) {
            this.toast.show(
                `Captured ${Math.round(finished.achievedFps)} fps of the ${finished.targetFps} fps target. ` +
                    'Try a lower frame rate or resolution.',
                'error',
                FPS_WARNING_DURATION_MS,
            );
        }
    }

    /**
     * The download may finish before this window is listening, so the stored
     * status is queried as well. Listening first means neither order loses
     * it, and an event that lands mid-query is newer than the query result.
     */
    private async watchEncoder(): Promise<void> {
        let heard = false;
        await this.tauri.listen<EncoderStatus>('encoder_status', ({payload}) => {
            heard = true;
            this.encoderStatus.set(payload);
        });
        try {
            const status = await this.tauri.invoke<EncoderStatus>('get_encoder_status');
            if (!heard) {
                this.encoderStatus.set(status);
            }
        } catch {
            // Stays at downloading; the event still updates it.
        }
    }

    private reset(): void {
        this.starting.set(false);
        this.state.set(IDLE_RECORDING_STATE);
        this.countdown.set(null);
    }
}

/** Below this share of the target, the take visibly stutters. */
const FPS_WARNING_RATIO = 0.8;
const FPS_WARNING_DURATION_MS = 6000;

export function fellShortOfTarget(achievedFps: number | undefined, targetFps: number | undefined): boolean {
    if (!achievedFps || !targetFps || achievedFps <= 0 || targetFps <= 0) {
        return false;
    }
    return achievedFps < targetFps * FPS_WARNING_RATIO;
}

/** Tauri command rejections arrive as plain strings. */
export function describeError(error: unknown, fallback: string): string {
    return typeof error === 'string' && error.length > 0 ? error : fallback;
}
