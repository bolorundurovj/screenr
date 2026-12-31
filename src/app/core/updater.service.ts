import {inject, Injectable, signal} from '@angular/core';
import {TauriService} from './tauri.service';
import {ToastService} from './toast.service';
import {describeError} from './recording.service';

export interface UpdateInfo {
    version: string;
    currentVersion: string;
    notes: string | null;
}

export type UpdateState =
    | {status: 'idle'}
    | {status: 'checking'}
    | {status: 'up-to-date'}
    | {status: 'available'; update: UpdateInfo}
    | {status: 'installing'; update: UpdateInfo}
    | {status: 'error'; message: string; update?: UpdateInfo};

const LAST_CHECK_KEY = 'screenr.lastUpdateCheck';
const DAY_MS = 24 * 60 * 60 * 1000;

@Injectable({providedIn: 'root'})
export class UpdaterService {
    private tauri = inject(TauriService);
    private toast = inject(ToastService);

    readonly state = signal<UpdateState>({status: 'idle'});

    async check(): Promise<void> {
        const current = this.state().status;
        if (current === 'checking' || current === 'installing') {
            return;
        }
        this.state.set({status: 'checking'});
        try {
            const update = await this.tauri.invoke<UpdateInfo | null>('check_for_update');
            this.state.set(update ? {status: 'available', update} : {status: 'up-to-date'});
        } catch (e) {
            this.state.set({status: 'error', message: describeError(e, 'Could not check for updates')});
        }
    }

    async checkOnLaunch(now = Date.now()): Promise<void> {
        const last = Number(localStorage.getItem(LAST_CHECK_KEY) ?? 0);
        if (now - last < DAY_MS && now >= last) {
            return;
        }
        localStorage.setItem(LAST_CHECK_KEY, String(now));

        await this.check();
        const state = this.state();
        if (state.status === 'available') {
            this.toast.show(`ScreenR ${state.update.version} is available. Install it from Settings > About`);
        } else if (state.status === 'error') {
            this.state.set({status: 'idle'});
        }
    }

    /** On success the app restarts, so only failure comes back here. */
    async install(): Promise<void> {
        const current = this.state();
        const update =
            current.status === 'available' || current.status === 'error' ? current.update : undefined;
        if (!update) {
            return;
        }
        this.state.set({status: 'installing', update});
        try {
            await this.tauri.invoke('install_update');
        } catch (e) {
            this.state.set({
                status: 'error',
                message: describeError(e, 'Could not install the update'),
                update,
            });
        }
    }
}
