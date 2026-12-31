import {TestBed} from '@angular/core/testing';
import {beforeEach, describe, expect, it, vi} from 'vitest';
import {UpdateInfo, UpdaterService} from './updater.service';
import {TauriService} from './tauri.service';
import {ToastService} from './toast.service';

const UPDATE: UpdateInfo = {version: '2.1.0', currentVersion: '2.0.1', notes: 'Faster exports'};

function createService(invoke: (cmd: string) => Promise<unknown>) {
    const tauri = {invoke: vi.fn(invoke)};
    TestBed.configureTestingModule({providers: [{provide: TauriService, useValue: tauri}]});
    return {updater: TestBed.inject(UpdaterService), tauri};
}

describe('UpdaterService', () => {
    describe('launch check', () => {
        const DAY = 24 * 60 * 60 * 1000;
        beforeEach(() => localStorage.clear());

        it('checks at most once a day', async () => {
            const {updater, tauri} = createService(() => Promise.resolve(null));
            await updater.checkOnLaunch(10 * DAY);
            await updater.checkOnLaunch(10 * DAY + DAY / 2);
            expect(tauri.invoke).toHaveBeenCalledTimes(1);

            await updater.checkOnLaunch(11 * DAY + 1);
            expect(tauri.invoke).toHaveBeenCalledTimes(2);
        });

        it('mentions a found update', async () => {
            const {updater} = createService(() => Promise.resolve(UPDATE));
            await updater.checkOnLaunch(DAY);
            expect(TestBed.inject(ToastService).active()?.message).toContain('2.1.0');
        });

        it('stays quiet when the check fails', async () => {
            const {updater} = createService(() => Promise.reject('offline'));
            await updater.checkOnLaunch(DAY);
            expect(updater.state()).toEqual({status: 'idle'});
            expect(TestBed.inject(ToastService).active()).toBeFalsy();
        });
    });

    it('starts idle', () => {
        const {updater} = createService(() => Promise.resolve(null));
        expect(updater.state()).toEqual({status: 'idle'});
    });

    it('reports up to date when the backend finds nothing newer', async () => {
        const {updater, tauri} = createService(() => Promise.resolve(null));
        await updater.check();
        expect(tauri.invoke).toHaveBeenCalledWith('check_for_update');
        expect(updater.state()).toEqual({status: 'up-to-date'});
    });

    it('carries the newer release when one exists', async () => {
        const {updater} = createService(() => Promise.resolve(UPDATE));
        await updater.check();
        expect(updater.state()).toEqual({status: 'available', update: UPDATE});
    });

    it('shows the backend error when the check fails', async () => {
        const {updater} = createService(() => Promise.reject('Could not check for updates: offline'));
        await updater.check();
        expect(updater.state()).toEqual({status: 'error', message: 'Could not check for updates: offline'});
    });

    it('marks the state as checking while the request is in flight', async () => {
        let resolve!: (value: unknown) => void;
        const {updater, tauri} = createService(() => new Promise((r) => (resolve = r)));
        const pending = updater.check();
        expect(updater.state()).toEqual({status: 'checking'});

        await updater.check();
        expect(tauri.invoke).toHaveBeenCalledTimes(1);

        resolve(null);
        await pending;
        expect(updater.state()).toEqual({status: 'up-to-date'});
    });

    it('installs the found update', async () => {
        const {updater, tauri} = createService((cmd) =>
            cmd === 'check_for_update' ? Promise.resolve(UPDATE) : new Promise(() => undefined),
        );
        await updater.check();
        void updater.install();
        expect(tauri.invoke).toHaveBeenLastCalledWith('install_update');
        expect(updater.state()).toEqual({status: 'installing', update: UPDATE});
    });

    it('keeps the update on a failed install so it can be retried', async () => {
        const {updater} = createService((cmd) =>
            cmd === 'check_for_update'
                ? Promise.resolve(UPDATE)
                : Promise.reject('Stop the recording before installing the update'),
        );
        await updater.check();
        await updater.install();
        expect(updater.state()).toEqual({
            status: 'error',
            message: 'Stop the recording before installing the update',
            update: UPDATE,
        });
    });

    it('does nothing on install when no update was found', async () => {
        const {updater, tauri} = createService(() => Promise.resolve(null));
        await updater.check();
        await updater.install();
        expect(tauri.invoke).not.toHaveBeenCalledWith('install_update');
        expect(updater.state()).toEqual({status: 'up-to-date'});
    });
});
