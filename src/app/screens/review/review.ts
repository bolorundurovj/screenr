import {Component, computed, DestroyRef, ElementRef, inject, OnInit, signal, viewChild} from '@angular/core';
import {ActivatedRoute, Router} from '@angular/router';
import {convertFileSrc} from '@tauri-apps/api/core';
import {TauriService} from '../../core/tauri.service';
import {ToastService} from '../../core/toast.service';
import {describeError} from '../../core/recording.service';
import {WindowFrame} from '../../shared/window-frame/window-frame';
import {Icon} from '../../shared/icon/icon';

type ExportKind = 'mp4' | 'gif' | 'convert';

export interface TranscriptionProgress {
    path: string;
    stage: 'extracting' | 'uploading' | 'writing';
    done: number;
    total: number;
}

export function describeProgress(progress: TranscriptionProgress | null): string {
    switch (progress?.stage) {
        case 'uploading':
            return progress.total > 1
                ? `Transcribing part ${progress.done + 1} of ${progress.total}…`
                : 'Transcribing…';
        case 'writing':
            return 'Writing subtitles…';
        default:
            return 'Extracting audio…';
    }
}
export type TrimMode = 'precise' | 'fast';

const MIN_TRIM_SECONDS = 0.5;
const STEP_SECONDS = 1;
/** Matches the backend: re-encoding is cheap enough to be the default below this. */
export const PRECISE_DEFAULT_MAX_SECONDS = 60;

@Component({
    selector: 'app-review',
    imports: [WindowFrame, Icon],
    templateUrl: './review.html',
    host: {'(document:keydown)': 'onKeydown($event)'},
})
export class Review implements OnInit {
    private tauri = inject(TauriService);
    private route = inject(ActivatedRoute);
    private toast = inject(ToastService);
    readonly router = inject(Router);

    private readonly player = viewChild<ElementRef<HTMLVideoElement>>('player');

    readonly videoPath = signal('');
    readonly videoUrl = signal('');
    readonly duration = signal(0);
    readonly currentTime = signal(0);
    readonly isPlaying = signal(false);

    readonly trimStart = signal(0);
    readonly trimEnd = signal(0);
    readonly exporting = signal<ExportKind | null>(null);
    readonly loadError = signal<string | null>(null);
    readonly canConvert = signal(false);

    readonly trimModes: readonly {value: TrimMode; label: string}[] = [
        {value: 'precise', label: 'Precise'},
        {value: 'fast', label: 'Fast'},
    ];

    /** Null until the user picks a mode, so the default can follow the span length. */
    readonly trimModeChoice = signal<TrimMode | null>(null);
    readonly trimMode = computed<TrimMode>(
        () =>
            this.trimModeChoice() ??
            (this.trimEnd() - this.trimStart() < PRECISE_DEFAULT_MAX_SECONDS ? 'precise' : 'fast'),
    );

    readonly isGif = computed(() => /\.gif$/i.test(this.videoPath()));
    readonly isWebm = computed(() => /\.webm$/i.test(this.videoPath()));

    readonly bandLeft = computed(() => this.percentOf(this.trimStart()));
    readonly bandWidth = computed(() => this.percentOf(this.trimEnd()) - this.percentOf(this.trimStart()));

    readonly subtitlesUrl = signal('');
    readonly transcribing = signal(false);
    readonly transcriptionProgress = signal<TranscriptionProgress | null>(null);
    readonly transcriptionError = signal<string | null>(null);
    readonly progressLabel = computed(() => describeProgress(this.transcriptionProgress()));

    private readonly destroyRef = inject(DestroyRef);

    constructor() {
        // A job may have been started after the take was saved, so progress is
        // followed by event rather than only through the command's reply.
        const unlisten = [
            this.tauri.listen<TranscriptionProgress>('transcription_progress', ({payload}) => {
                if (payload.path === this.videoPath()) {
                    this.transcribing.set(true);
                    this.transcriptionProgress.set(payload);
                }
            }),
            this.tauri.listen<{path: string}>('transcription_finished', ({payload}) => {
                if (payload.path === this.videoPath()) {
                    this.endTranscription(null);
                    void this.loadSubtitles();
                }
            }),
            this.tauri.listen<{path: string; error: string}>('transcription_failed', ({payload}) => {
                if (payload.path === this.videoPath()) {
                    this.endTranscription(payload.error);
                }
            }),
        ];
        this.destroyRef.onDestroy(() => {
            for (const pending of unlisten) {
                void pending?.then((stop) => stop()).catch(() => undefined);
            }
            this.revokeSubtitles();
        });
    }

    ngOnInit(): void {
        const path = this.route.snapshot.queryParamMap.get('path');
        if (!path) {
            void this.router.navigate(['/library']);
            return;
        }
        this.load(path);
    }

    get fileName(): string {
        return this.videoPath().split(/[\\/]/).pop() ?? '';
    }

    onLoadedMetadata(): void {
        const video = this.player()?.nativeElement;
        if (!video || !Number.isFinite(video.duration)) {
            return;
        }
        this.loadError.set(null);
        this.canConvert.set(false);
        this.duration.set(video.duration);
        this.trimStart.set(0);
        this.trimEnd.set(video.duration);
    }

    onLoadError(): void {
        // WebView2 and WebKit play MP4 and WebM, but not Matroska. Anything else
        // is usually a file the asset protocol is not scoped to.
        const isMkv = this.fileName.split('.').pop()?.toLowerCase() === 'mkv';
        this.canConvert.set(isMkv);
        this.loadError.set(
            isMkv
                ? 'This window cannot play .mkv files. The take is still saved, and you can convert it to MP4 to watch it here.'
                : 'Could not load this take for playback.',
        );
    }

    onTimeUpdate(): void {
        const video = this.player()?.nativeElement;
        if (!video) {
            return;
        }
        this.currentTime.set(video.currentTime);

        // Keep playback inside the selected span so the preview matches the
        // export. Only while playing, so seeking to the end handle stays there.
        if (!video.paused && video.currentTime >= this.trimEnd()) {
            video.pause();
            video.currentTime = this.trimStart();
            this.isPlaying.set(false);
        }
    }

    togglePlay(): void {
        const video = this.player()?.nativeElement;
        if (!video) {
            return;
        }
        if (video.paused) {
            if (video.currentTime < this.trimStart() || video.currentTime >= this.trimEnd()) {
                video.currentTime = this.trimStart();
            }
            void video.play();
            this.isPlaying.set(true);
        } else {
            video.pause();
            this.isPlaying.set(false);
        }
    }

    seek(value: string | number): void {
        const target = Math.min(this.duration(), Math.max(0, Number(value)));
        if (!Number.isFinite(target)) {
            return;
        }
        this.seekTo(target);
    }

    step(delta: number): void {
        this.seek(this.currentTime() + delta);
    }

    setTrimStart(value: string | number): void {
        const next = Math.min(Number(value), this.trimEnd() - MIN_TRIM_SECONDS);
        this.trimStart.set(Math.max(0, next));
        this.seekTo(this.trimStart());
    }

    setTrimEnd(value: string | number): void {
        const next = Math.max(Number(value), this.trimStart() + MIN_TRIM_SECONDS);
        this.trimEnd.set(Math.min(this.duration(), next));
        this.seekTo(this.trimEnd());
    }

    onKeydown(event: KeyboardEvent): void {
        if (this.isGif() || this.duration() <= 0 || event.ctrlKey || event.metaKey || event.altKey) {
            return;
        }
        const target = event.target as HTMLElement | null;
        if (
            target?.isContentEditable ||
            target instanceof HTMLTextAreaElement ||
            target instanceof HTMLSelectElement
        ) {
            return;
        }
        const inRange = target instanceof HTMLInputElement && target.type === 'range';
        if (target instanceof HTMLInputElement && !inRange) {
            return;
        }

        switch (event.key) {
            case ' ':
                // Also stops Space from re-activating a focused button.
                event.preventDefault();
                this.togglePlay();
                break;
            case 'ArrowLeft':
            case 'ArrowRight':
                // A focused slider already handles its own arrow keys.
                if (inRange) {
                    return;
                }
                event.preventDefault();
                this.step(event.key === 'ArrowLeft' ? -STEP_SECONDS : STEP_SECONDS);
                break;
            case 'i':
            case 'I':
                this.setTrimStart(this.currentTime());
                break;
            case 'o':
            case 'O':
                this.setTrimEnd(this.currentTime());
                break;
        }
    }

    format(seconds: number): string {
        if (!Number.isFinite(seconds)) {
            return '0:00';
        }
        const minutes = Math.floor(seconds / 60);
        const rest = Math.floor(seconds % 60);
        return `${minutes}:${String(rest).padStart(2, '0')}`;
    }

    async exportAs(kind: 'mp4' | 'gif'): Promise<void> {
        if (this.exporting()) {
            return;
        }
        this.exporting.set(kind);
        this.toast.show(kind === 'gif' ? 'Rendering GIF…' : 'Rendering MP4…');

        const range = {path: this.videoPath(), startSecs: this.trimStart(), endSecs: this.trimEnd()};
        try {
            if (kind === 'gif') {
                await this.tauri.invoke<string>('export_gif', range);
            } else {
                await this.tauri.invoke<string>('trim_video', {...range, mode: this.trimMode()});
            }
            this.toast.show(
                kind === 'gif' ? 'GIF saved to your library' : 'MP4 saved to your library',
                'success',
            );
        } catch (e) {
            this.toast.show(describeError(e, 'Export failed'), 'error');
        } finally {
            this.exporting.set(null);
        }
    }

    async convertToMp4(): Promise<void> {
        if (this.exporting()) {
            return;
        }
        this.exporting.set('convert');
        this.toast.show('Converting to MP4…');
        try {
            const converted = await this.tauri.invoke<string>('convert_to_mp4', {path: this.videoPath()});
            this.toast.show('MP4 saved to your library', 'success');
            this.load(converted);
        } catch (e) {
            this.toast.show(describeError(e, 'Conversion failed'), 'error');
        } finally {
            this.exporting.set(null);
        }
    }

    async discard(): Promise<void> {
        try {
            await this.tauri.invoke('delete_take', {path: this.videoPath()});
            this.toast.show('Take discarded');
            await this.router.navigate(['/capture']);
        } catch (e) {
            this.toast.show(describeError(e, 'Could not discard take'), 'error');
        }
    }

    private load(path: string): void {
        this.loadError.set(null);
        this.canConvert.set(false);
        this.duration.set(0);
        this.currentTime.set(0);
        this.isPlaying.set(false);
        this.videoPath.set(path);
        this.videoUrl.set(convertFileSrc(path));

        this.revokeSubtitles();
        this.endTranscription(null);
        if (!this.isGif()) {
            void this.loadSubtitles();
            void this.followRunningJob(path);
        }
    }

    async generateSubtitles(): Promise<void> {
        if (this.transcribing() || this.isGif()) {
            return;
        }
        const path = this.videoPath();
        this.transcribing.set(true);
        this.transcriptionError.set(null);
        this.transcriptionProgress.set(null);
        try {
            await this.tauri.invoke<string>('transcribe_take', {path});
            if (path === this.videoPath()) {
                this.endTranscription(null);
                await this.loadSubtitles();
                this.toast.show('Subtitles saved beside the take', 'success');
            }
        } catch (e) {
            if (path === this.videoPath()) {
                const message = describeError(e, 'Transcription failed');
                this.endTranscription(message);
                this.toast.show(message, 'error');
            }
        }
    }

    /** A track added after the video loaded starts hidden. */
    onTrackLoad(event: Event): void {
        const track = (event.target as HTMLTrackElement | null)?.track;
        if (track) {
            track.mode = 'showing';
        }
    }

    private async loadSubtitles(): Promise<void> {
        const path = this.videoPath();
        try {
            const vtt = await this.tauri.invoke<string | null>('read_subtitles', {path});
            if (path !== this.videoPath()) {
                return;
            }
            this.revokeSubtitles();
            if (vtt) {
                this.subtitlesUrl.set(URL.createObjectURL(new Blob([vtt], {type: 'text/vtt'})));
            }
        } catch {
            // Playback works without subtitles.
        }
    }

    private async followRunningJob(path: string): Promise<void> {
        try {
            const running = await this.tauri.invoke<boolean>('is_transcribing', {path});
            if (running && path === this.videoPath()) {
                this.transcribing.set(true);
            }
        } catch {
            // The progress events still arrive.
        }
    }

    private revokeSubtitles(): void {
        const url = this.subtitlesUrl();
        if (url) {
            URL.revokeObjectURL(url);
            this.subtitlesUrl.set('');
        }
    }

    private endTranscription(error: string | null): void {
        this.transcribing.set(false);
        this.transcriptionProgress.set(null);
        this.transcriptionError.set(error);
    }

    private percentOf(seconds: number): number {
        const duration = this.duration();
        return duration > 0 ? (Math.min(Math.max(seconds, 0), duration) / duration) * 100 : 0;
    }

    private seekTo(seconds: number): void {
        this.currentTime.set(seconds);
        const video = this.player()?.nativeElement;
        if (video) {
            video.currentTime = seconds;
        }
    }
}
