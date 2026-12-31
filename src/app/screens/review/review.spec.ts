import {TestBed} from '@angular/core/testing';
import {ActivatedRoute, Router} from '@angular/router';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {Review} from './review';
import {TauriService} from '../../core/tauri.service';

function routeWith(path: string | null) {
    return {
        snapshot: {queryParamMap: {get: () => path}},
    };
}

/**
 * Builds the component without rendering it. The template is not needed: the
 * trim maths guards every video access with optional chaining.
 */
function createReview(path: string | null = 'C:/takes/ScreenR-1.mp4') {
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({
        providers: [
            {provide: ActivatedRoute, useValue: routeWith(path)},
            {provide: Router, useValue: {navigate: vi.fn()}},
            {provide: TauriService, useValue: {invoke: vi.fn(), listen: vi.fn()}},
        ],
    });
    return TestBed.runInInjectionContext(() => new Review());
}

describe('Review', () => {
    let review: Review;

    beforeEach(() => {
        review = createReview();
        review.ngOnInit();
    });

    describe('formatting', () => {
        it('renders minutes and padded seconds', () => {
            expect(review.format(0)).toBe('0:00');
            expect(review.format(9)).toBe('0:09');
            expect(review.format(75)).toBe('1:15');
            expect(review.format(600)).toBe('10:00');
        });

        it('truncates fractional seconds rather than rounding up', () => {
            expect(review.format(59.9)).toBe('0:59');
        });

        it('survives a duration the browser has not resolved yet', () => {
            expect(review.format(NaN)).toBe('0:00');
            expect(review.format(Infinity)).toBe('0:00');
        });
    });

    describe('file name', () => {
        it('takes the last segment of a Windows path', () => {
            expect(review.fileName).toBe('ScreenR-1.mp4');
        });

        it('handles a POSIX path too', () => {
            const posix = createReview('/home/me/Videos/ScreenR/take.mp4');
            posix.ngOnInit();
            expect(posix.fileName).toBe('take.mp4');
        });
    });

    describe('trim range', () => {
        beforeEach(() => {
            review.duration.set(60);
            review.trimStart.set(0);
            review.trimEnd.set(60);
        });

        it('moves the start handle', () => {
            review.setTrimStart('10');
            expect(review.trimStart()).toBe(10);
        });

        it('moves the end handle', () => {
            review.setTrimEnd('45');
            expect(review.trimEnd()).toBe(45);
        });

        it('never lets the start pass the end', () => {
            review.setTrimStart('90');
            expect(review.trimStart()).toBeLessThan(review.trimEnd());
        });

        it('never lets the end pass the start', () => {
            review.trimStart.set(30);
            review.setTrimEnd('5');
            expect(review.trimEnd()).toBeGreaterThan(review.trimStart());
        });

        it('keeps at least half a second selected', () => {
            review.setTrimStart('90');
            expect(review.trimEnd() - review.trimStart()).toBeGreaterThanOrEqual(0.5);
        });

        it('clamps the start at zero', () => {
            review.setTrimStart('-30');
            expect(review.trimStart()).toBe(0);
        });

        it('clamps the end at the duration', () => {
            review.setTrimEnd('900');
            expect(review.trimEnd()).toBe(60);
        });
    });

    describe('playback errors', () => {
        it('explains that the window cannot decode Matroska and offers a conversion', () => {
            const mkv = createReview('C:/takes/take.mkv');
            mkv.ngOnInit();
            mkv.onLoadError();

            expect(mkv.loadError()).toContain('.mkv');
            expect(mkv.loadError()).toContain('still saved');
            expect(mkv.canConvert()).toBe(true);
        });

        it('does not blame the container for a WebM failure', () => {
            const webm = createReview('C:/takes/take.webm');
            webm.ngOnInit();
            webm.onLoadError();

            expect(webm.loadError()).toBe('Could not load this take for playback.');
            expect(webm.canConvert()).toBe(false);
        });

        it('falls back to a generic message for other failures', () => {
            review.onLoadError();
            expect(review.loadError()).toBe('Could not load this take for playback.');
            expect(review.canConvert()).toBe(false);
        });

        it('renders a Convert to MP4 button for an unplayable MKV', () => {
            createReview('C:/takes/take.mkv');
            const fixture = TestBed.createComponent(Review);
            fixture.detectChanges();
            fixture.componentInstance.onLoadError();
            fixture.detectChanges();

            expect((fixture.nativeElement as HTMLElement).textContent).toContain('Convert to MP4');
        });

        it('converts through the backend and switches to the MP4', async () => {
            const mkv = createReview('C:/takes/take.mkv');
            mkv.ngOnInit();
            mkv.onLoadError();
            const invoke = TestBed.inject(TauriService).invoke as ReturnType<typeof vi.fn>;
            invoke.mockResolvedValue('C:/takes/take.mp4');

            await mkv.convertToMp4();

            expect(invoke).toHaveBeenCalledWith('convert_to_mp4', {path: 'C:/takes/take.mkv'});
            expect(mkv.videoPath()).toBe('C:/takes/take.mp4');
            expect(mkv.loadError()).toBeNull();
            expect(mkv.canConvert()).toBe(false);
            expect(mkv.exporting()).toBeNull();
        });
    });

    describe('timeline', () => {
        beforeEach(() => {
            review.duration.set(100);
            review.trimStart.set(0);
            review.trimEnd.set(100);
        });

        it('seeks the playhead within the take', () => {
            review.seek('42');
            expect(review.currentTime()).toBe(42);
            review.seek('500');
            expect(review.currentTime()).toBe(100);
            review.seek('-5');
            expect(review.currentTime()).toBe(0);
        });

        it('moves the playhead to the end handle when it moves', () => {
            review.setTrimEnd('70');
            expect(review.currentTime()).toBe(70);
        });

        it('moves the playhead to the start handle when it moves', () => {
            review.setTrimStart('20');
            expect(review.currentTime()).toBe(20);
        });

        it('draws the trim range as a band on the track', () => {
            review.trimStart.set(25);
            review.trimEnd.set(75);
            expect(review.bandLeft()).toBe(25);
            expect(review.bandWidth()).toBe(50);
        });

        it('has no band before the duration is known', () => {
            review.duration.set(0);
            expect(review.bandLeft()).toBe(0);
            expect(review.bandWidth()).toBe(0);
        });
    });

    describe('keyboard', () => {
        function press(key: string, init: KeyboardEventInit = {}, target?: EventTarget) {
            const event = new KeyboardEvent('keydown', {key, cancelable: true, ...init});
            if (target) {
                Object.defineProperty(event, 'target', {value: target});
            }
            review.onKeydown(event);
            return event;
        }

        beforeEach(() => {
            review.duration.set(60);
            review.trimStart.set(0);
            review.trimEnd.set(60);
            review.currentTime.set(10);
        });

        it('steps one second with the arrow keys', () => {
            press('ArrowRight');
            expect(review.currentTime()).toBe(11);
            press('ArrowLeft');
            press('ArrowLeft');
            expect(review.currentTime()).toBe(9);
        });

        it('sets the trim in and out points with I and O', () => {
            press('i');
            expect(review.trimStart()).toBe(10);
            review.currentTime.set(40);
            press('O');
            expect(review.trimEnd()).toBe(40);
        });

        it('toggles playback with Space and swallows the default', () => {
            const toggle = vi.spyOn(review, 'togglePlay');
            const event = press(' ');
            expect(toggle).toHaveBeenCalled();
            expect(event.defaultPrevented).toBe(true);
        });

        it('leaves arrow keys to a focused slider', () => {
            const slider = document.createElement('input');
            slider.type = 'range';
            press('ArrowRight', {}, slider);
            expect(review.currentTime()).toBe(10);
        });

        it('ignores keys typed into a text field', () => {
            const field = document.createElement('input');
            field.type = 'text';
            press('i', {}, field);
            expect(review.trimStart()).toBe(0);
        });

        it('ignores shortcuts with modifiers', () => {
            press('ArrowRight', {ctrlKey: true});
            expect(review.currentTime()).toBe(10);
        });

        it('does nothing until the take has loaded', () => {
            review.duration.set(0);
            press('ArrowRight');
            expect(review.currentTime()).toBe(10);
        });
    });

    describe('MP4 export mode', () => {
        it('defaults to precise for a short span', () => {
            review.duration.set(30);
            review.trimEnd.set(30);
            expect(review.trimMode()).toBe('precise');
        });

        it('defaults to fast for a long span', () => {
            review.duration.set(600);
            review.trimEnd.set(600);
            expect(review.trimMode()).toBe('fast');
        });

        it('keeps the mode the user picked', () => {
            review.duration.set(600);
            review.trimEnd.set(600);
            review.trimModeChoice.set('precise');
            expect(review.trimMode()).toBe('precise');
        });

        it('sends the mode with an MP4 export', async () => {
            review.duration.set(20);
            review.trimStart.set(2);
            review.trimEnd.set(12);
            const invoke = TestBed.inject(TauriService).invoke as ReturnType<typeof vi.fn>;
            invoke.mockResolvedValue('C:/takes/ScreenR-1-trimmed.mp4');

            await review.exportAs('mp4');

            expect(invoke).toHaveBeenCalledWith('trim_video', {
                path: 'C:/takes/ScreenR-1.mp4',
                startSecs: 2,
                endSecs: 12,
                mode: 'precise',
            });
        });

        it('does not send a mode with a GIF export', async () => {
            review.duration.set(20);
            review.trimEnd.set(20);
            const invoke = TestBed.inject(TauriService).invoke as ReturnType<typeof vi.fn>;
            invoke.mockResolvedValue('C:/takes/ScreenR-1.gif');

            await review.exportAs('gif');

            expect(invoke).toHaveBeenCalledWith('export_gif', {
                path: 'C:/takes/ScreenR-1.mp4',
                startSecs: 0,
                endSecs: 20,
            });
        });
    });

    describe('GIF takes', () => {
        function render(path: string) {
            createReview(path);
            const fixture = TestBed.createComponent(Review);
            fixture.detectChanges();
            return {review: fixture.componentInstance, element: fixture.nativeElement as HTMLElement};
        }

        it('recognises a GIF by its extension, ignoring case', () => {
            const gif = createReview('C:/takes/ScreenR-1.GIF');
            gif.ngOnInit();
            expect(gif.isGif()).toBe(true);
            expect(review.isGif()).toBe(false);
        });

        it('shows the GIF as an image and hides trim and export', () => {
            const {element} = render('C:/takes/ScreenR-1.gif');

            expect(element.querySelector('img')?.getAttribute('src')).toContain('ScreenR-1.gif');
            expect(element.querySelector('video')).toBeNull();
            expect(element.querySelectorAll('input[type="range"]')).toHaveLength(0);
            expect(element.textContent).not.toContain('Export GIF');
            expect(element.textContent).not.toContain('Export MP4');
            expect(element.textContent).toContain('Discard');
        });

        it('keeps trim and export for a video take', () => {
            const {element} = render('C:/takes/ScreenR-1.mp4');

            expect(element.querySelector('video')).not.toBeNull();
            expect(element.querySelectorAll('input[type="range"]')).toHaveLength(3);
            expect(element.querySelector('[aria-label="Playhead"]')).not.toBeNull();
            expect(element.textContent).toContain('Export GIF');
            expect(element.textContent).toContain('Export MP4');
        });
    });

    it('redirects to the library when opened without a take', () => {
        const router = {navigate: vi.fn()};
        TestBed.resetTestingModule();
        TestBed.configureTestingModule({
            providers: [
                {provide: ActivatedRoute, useValue: routeWith(null)},
                {provide: Router, useValue: router},
                {provide: TauriService, useValue: {invoke: vi.fn(), listen: vi.fn()}},
            ],
        });
        const orphan = TestBed.runInInjectionContext(() => new Review());
        orphan.ngOnInit();

        expect(router.navigate).toHaveBeenCalledWith(['/library']);
    });
});

describe('Review subtitles', () => {
    type Handler = (event: {payload: unknown}) => void;

    function setup(invokeImpl: (cmd: string) => unknown) {
        const handlers = new Map<string, Handler>();
        const invoke = vi.fn((cmd: string) => Promise.resolve(invokeImpl(cmd)));
        const listen = vi.fn((event: string, handler: Handler) => {
            handlers.set(event, handler);
            return Promise.resolve(() => undefined);
        });
        TestBed.resetTestingModule();
        TestBed.configureTestingModule({
            providers: [
                {provide: ActivatedRoute, useValue: routeWith('C:/takes/ScreenR-1.mp4')},
                {provide: Router, useValue: {navigate: vi.fn()}},
                {provide: TauriService, useValue: {invoke, listen}},
            ],
        });
        const review = TestBed.runInInjectionContext(() => new Review());
        return {review, invoke, handlers};
    }

    const flush = () => new Promise((resolve) => setTimeout(resolve));

    beforeEach(() => {
        URL.createObjectURL = vi.fn(() => 'blob:subs');
        URL.revokeObjectURL = vi.fn();
    });

    it('loads existing subtitles as a WebVTT track', async () => {
        const {review, invoke} = setup((cmd) => (cmd === 'read_subtitles' ? 'WEBVTT\n\n' : false));
        review.ngOnInit();
        await flush();

        expect(invoke).toHaveBeenCalledWith('read_subtitles', {path: 'C:/takes/ScreenR-1.mp4'});
        expect(review.subtitlesUrl()).toBe('blob:subs');
    });

    it('generates subtitles and shows them when done', async () => {
        let hasSubs = false;
        const {review, invoke} = setup((cmd) => {
            if (cmd === 'transcribe_take') {
                hasSubs = true;
                return 'C:/takes/ScreenR-1.srt';
            }
            return cmd === 'read_subtitles' && hasSubs ? 'WEBVTT\n\n' : null;
        });
        review.ngOnInit();
        await flush();
        expect(review.subtitlesUrl()).toBe('');

        await review.generateSubtitles();

        expect(invoke).toHaveBeenCalledWith('transcribe_take', {path: 'C:/takes/ScreenR-1.mp4'});
        expect(review.transcribing()).toBe(false);
        expect(review.subtitlesUrl()).toBe('blob:subs');
    });

    it('reports a failed transcription', async () => {
        const {review} = setup((cmd) => {
            if (cmd === 'transcribe_take') {
                throw 'Could not reach http://127.0.0.1:8080/inference';
            }
            return null;
        });
        review.ngOnInit();

        await review.generateSubtitles().catch(() => undefined);

        expect(review.transcribing()).toBe(false);
        expect(review.transcriptionError()).toContain('Could not reach');
    });

    it('follows progress events for this take only', async () => {
        const {review, handlers} = setup(() => null);
        review.ngOnInit();

        handlers.get('transcription_progress')?.({
            payload: {path: 'C:/takes/other.mp4', stage: 'uploading', done: 0, total: 1},
        });
        expect(review.transcribing()).toBe(false);

        handlers.get('transcription_progress')?.({
            payload: {path: 'C:/takes/ScreenR-1.mp4', stage: 'uploading', done: 1, total: 3},
        });
        expect(review.transcribing()).toBe(true);
        expect(review.progressLabel()).toBe('Transcribing part 2 of 3…');

        handlers.get('transcription_failed')?.({payload: {path: 'C:/takes/ScreenR-1.mp4', error: 'boom'}});
        expect(review.transcribing()).toBe(false);
        expect(review.transcriptionError()).toBe('boom');
    });
});
