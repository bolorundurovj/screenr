import {Component, inject} from '@angular/core';
import {RouterOutlet} from '@angular/router';
import {getCurrentWindow} from '@tauri-apps/api/window';
import {ToastService, ToastType} from './core/toast.service';
import {WindowChromeService} from './core/window-chrome.service';
import {UpdaterService} from './core/updater.service';

@Component({
    selector: 'app-root',
    imports: [RouterOutlet],
    templateUrl: './app.component.html',
})
export class AppComponent {
    readonly toast = inject(ToastService);

    constructor() {
        inject(WindowChromeService).start();
        if (getCurrentWindow().label === 'main') {
            void inject(UpdaterService).checkOnLaunch();
        }
    }

    readonly toastStyles: Record<ToastType, string> = {
        neutral: 'bg-surface text-ink border border-border',
        success: 'bg-success text-white',
        error: 'bg-danger text-white',
    };
}
