import {Component, computed, inject, signal} from '@angular/core';
import {RecordingService} from '../../core/recording.service';
import {SettingsService} from '../../core/settings.service';
import {TauriService} from '../../core/tauri.service';
import {ThemeService} from '../../core/theme.service';
import {Icon} from '../../shared/icon/icon';
import {DrawAction, DrawState, DrawTool, IDLE_DRAW_STATE} from '../draw/strokes';

interface BarStyle {
    surface: string;
    hover: string;
    divider: string;
    ring: string;
    active: string;
}

const DARK_BAR: BarStyle = {
    surface: 'border-white/15 bg-[rgba(16,20,24,0.8)] text-white shadow-[0_18px_44px_-14px_rgba(0,0,0,0.6)]',
    hover: 'hover:bg-white/15',
    divider: 'bg-white/20',
    ring: 'focus-visible:ring-white/60',
    active: 'bg-white/20',
};

const LIGHT_BAR: BarStyle = {
    surface:
        'border-black/10 bg-[rgba(250,251,252,0.9)] text-[#15181c] shadow-[0_18px_44px_-14px_rgba(0,0,0,0.3)]',
    hover: 'hover:bg-black/[0.07]',
    divider: 'bg-black/15',
    ring: 'focus-visible:ring-black/40',
    active: 'bg-black/10',
};

/**
 * Contents of the floating control bar window shown while recording.
 *
 * The window is sized to the bar itself rather than the whole screen, so the
 * desktop underneath stays clickable while it is being captured.
 */
@Component({
    selector: 'app-overlay',
    imports: [Icon],
    templateUrl: './overlay.html',
})
export class Overlay {
    readonly recording = inject(RecordingService);
    private settings = inject(SettingsService);
    private theme = inject(ThemeService);
    private tauri = inject(TauriService);

    readonly elapsed = computed(() => formatElapsed(this.recording.state().elapsedSecs));

    readonly light = computed(
        () => (this.settings.settings()?.overlayFollowsTheme ?? false) && !this.theme.isDark(),
    );
    readonly bar = computed(() => (this.light() ? LIGHT_BAR : DARK_BAR));

    readonly draw = signal<DrawState>(IDLE_DRAW_STATE);
    readonly drawReady = computed(() => this.draw().availability === 'ready');
    readonly penTitle = computed(() => {
        const draw = this.draw();
        switch (draw.availability) {
            case 'ready':
                return draw.enabled ? 'Stop drawing (Esc)' : 'Draw on screen (Ctrl+Shift+D)';
            case 'windowTake':
                return 'Drawing is not recorded in window captures yet';
            default:
                return 'Drawing is unavailable for this take';
        }
    });

    constructor() {
        this.tauri.listen<DrawState>('draw_state', ({payload}) => this.draw.set(payload));
        this.tauri
            .invoke<DrawState>('get_draw_state')
            .then((state) => this.draw.set(state))
            .catch(() => undefined);
    }

    penClicked(): Promise<void> {
        const draw = this.draw();
        return draw.enabled && draw.tool !== 'pen' ? this.selectTool('pen') : this.togglePen();
    }

    togglePen(): Promise<void> {
        if (!this.drawReady()) {
            return Promise.resolve();
        }
        return this.setDraw({enabled: !this.draw().enabled});
    }

    selectTool(tool: DrawTool): Promise<void> {
        return this.setDraw({tool, enabled: true});
    }

    toggleFade(): Promise<void> {
        return this.setDraw({fade: !this.draw().fade});
    }

    async sendAction(action: DrawAction): Promise<void> {
        await this.tauri.invoke('draw_action', {action}).catch(() => undefined);
    }

    private async setDraw(patch: Partial<Pick<DrawState, 'enabled' | 'tool' | 'fade'>>): Promise<void> {
        try {
            this.draw.set(await this.tauri.invoke<DrawState>('set_draw_state', patch));
        } catch {
            // The draw_state event still brings the bar up to date.
        }
    }
}

/** HH:MM:SS, matching the design's monospace timer. */
function formatElapsed(totalSeconds: number): string {
    const hours = Math.floor(totalSeconds / 3600);
    const minutes = Math.floor((totalSeconds % 3600) / 60);
    const seconds = Math.floor(totalSeconds % 60);
    return [hours, minutes, seconds].map((part) => String(part).padStart(2, '0')).join(':');
}
