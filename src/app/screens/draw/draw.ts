import {Component, computed, DestroyRef, ElementRef, inject, signal, viewChild} from '@angular/core';
import {TauriService} from '../../core/tauri.service';
import {SettingsService} from '../../core/settings.service';
import {
    DrawAction,
    DrawState,
    IDLE_DRAW_STATE,
    Stroke,
    strokeOpacity,
    strokeStyle,
    visibleStrokes,
} from './strokes';

const DEFAULT_PEN_COLOR = '#e5484d';

/**
 * This window is left in the capture so strokes are recorded; the tools live
 * on the control bar because that is hidden from capture.
 */
@Component({
    selector: 'app-draw',
    templateUrl: './draw.html',
    host: {
        '(window:keydown)': 'onKeydown($event)',
        '(window:resize)': 'render()',
    },
})
export class Draw {
    private tauri = inject(TauriService);
    private settings = inject(SettingsService);

    readonly state = signal<DrawState>(IDLE_DRAW_STATE);
    readonly penColor = computed(() => this.settings.settings()?.penColor || DEFAULT_PEN_COLOR);

    private readonly canvas = viewChild<ElementRef<HTMLCanvasElement>>('canvas');
    private strokeList: Stroke[] = [];
    private current: Stroke | null = null;
    private frame: number | null = null;

    get strokes(): readonly Stroke[] {
        return this.strokeList;
    }

    constructor() {
        this.tauri.listen<DrawState>('draw_state', ({payload}) => this.applyState(payload));
        this.tauri.listen<DrawAction>('draw_action', ({payload}) => this.handleAction(payload));
        this.tauri
            .invoke<DrawState>('get_draw_state')
            .then((state) => this.applyState(state))
            .catch(() => undefined);

        inject(DestroyRef).onDestroy(() => {
            if (this.frame !== null) {
                cancelAnimationFrame(this.frame);
            }
        });
    }

    handleAction(action: DrawAction): void {
        if (action === 'undo') {
            this.strokeList = this.strokeList.slice(0, -1);
        } else {
            this.strokeList = [];
            this.current = null;
        }
        this.render();
    }

    onKeydown(event: KeyboardEvent): void {
        if (event.key === 'Escape' && this.state().enabled) {
            void this.tauri.invoke('set_draw_state', {enabled: false}).catch(() => undefined);
        }
    }

    onPointerDown(event: PointerEvent): void {
        if (!this.state().enabled || event.button !== 0) {
            return;
        }
        (event.target as Element | null)?.setPointerCapture?.(event.pointerId);
        this.current = {
            tool: this.state().tool,
            color: this.penColor(),
            points: [{x: event.clientX, y: event.clientY}],
            finishedAt: null,
        };
        this.strokeList = [...this.strokeList, this.current];
        this.render();
    }

    onPointerMove(event: PointerEvent): void {
        if (!this.current) {
            return;
        }
        this.current.points.push({x: event.clientX, y: event.clientY});
        this.render();
    }

    onPointerUp(): void {
        if (!this.current) {
            return;
        }
        this.current.finishedAt = Date.now();
        this.current = null;
        this.render();
    }

    render(): void {
        const canvas = this.canvas()?.nativeElement;
        const context = canvas?.getContext('2d');
        if (!canvas || !context) {
            return;
        }

        const ratio = window.devicePixelRatio || 1;
        const width = Math.round(canvas.clientWidth * ratio);
        const height = Math.round(canvas.clientHeight * ratio);
        if (canvas.width !== width || canvas.height !== height) {
            canvas.width = width;
            canvas.height = height;
        }

        context.setTransform(ratio, 0, 0, ratio, 0, 0);
        context.clearRect(0, 0, canvas.clientWidth, canvas.clientHeight);
        context.lineCap = 'round';
        context.lineJoin = 'round';

        const now = Date.now();
        const fade = this.state().fade;
        for (const stroke of this.strokeList) {
            const style = strokeStyle(stroke.tool);
            context.globalAlpha = style.alpha * strokeOpacity(stroke, now, fade);
            context.strokeStyle = stroke.color;
            context.lineWidth = style.width;
            context.beginPath();
            const [first, ...rest] = stroke.points;
            context.moveTo(first.x, first.y);
            // A single click still leaves a dot.
            for (const point of rest.length > 0 ? rest : [first]) {
                context.lineTo(point.x, point.y);
            }
            context.stroke();
        }
        context.globalAlpha = 1;

        this.scheduleFade();
    }

    private applyState(state: DrawState): void {
        this.state.set(state);
        if (!state.enabled) {
            this.onPointerUp();
        }
        this.render();
    }

    private scheduleFade(): void {
        if (
            this.frame !== null ||
            !this.state().fade ||
            !this.strokeList.some((s) => s.finishedAt !== null)
        ) {
            return;
        }
        this.frame = requestAnimationFrame(() => {
            this.frame = null;
            this.strokeList = visibleStrokes(this.strokeList, Date.now(), this.state().fade);
            this.render();
        });
    }
}
