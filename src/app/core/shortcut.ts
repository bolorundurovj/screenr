import {signal} from '@angular/core';

/**
 * The OS consumes the current shortcut before the webview sees it, so the
 * record toggle must ignore it while Settings records a new one.
 */
export const shortcutRecorderActive = signal(false);

const MODIFIER_CODES = new Set([
    'ControlLeft',
    'ControlRight',
    'ShiftLeft',
    'ShiftRight',
    'AltLeft',
    'AltRight',
    'MetaLeft',
    'MetaRight',
    'OSLeft',
    'OSRight',
]);

export function isMacPlatform(): boolean {
    return (
        typeof navigator !== 'undefined' && /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent)
    );
}

/** Mirrors the backend default so the hint is right before settings load. */
export function defaultShortcut(mac = isMacPlatform()): string {
    return mac ? 'Cmd+Shift+R' : 'Ctrl+Shift+R';
}

/** Must stay in the form the backend accelerator parser accepts. */
function keyName(code: string): string | null {
    if (!code || MODIFIER_CODES.has(code)) {
        return null;
    }
    const letter = /^Key([A-Z])$/.exec(code);
    if (letter) {
        return letter[1];
    }
    const digit = /^Digit(\d)$/.exec(code);
    if (digit) {
        return digit[1];
    }
    return code;
}

export type ShortcutCapture =
    | {kind: 'pending'}
    | {kind: 'cancel'}
    | {kind: 'invalid'; reason: string}
    | {kind: 'done'; shortcut: string};

/**
 * Combinations without Ctrl, Alt or Cmd are refused because a global shortcut
 * like that would swallow ordinary typing.
 */
export function captureShortcut(event: KeyboardEvent, mac = isMacPlatform()): ShortcutCapture {
    const key = keyName(event.code);
    if (!key) {
        return {kind: 'pending'};
    }

    const noModifiers = !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey;
    if (key === 'Escape' && noModifiers) {
        return {kind: 'cancel'};
    }

    if (!event.ctrlKey && !event.altKey && !event.metaKey) {
        return {
            kind: 'invalid',
            reason: `Include ${mac ? 'Cmd, Ctrl or Option' : 'Ctrl or Alt'} in the shortcut`,
        };
    }

    if (key === 'D' && event.ctrlKey && event.shiftKey && !event.altKey && !event.metaKey) {
        return {kind: 'invalid', reason: 'Ctrl+Shift+D is reserved for the drawing pen'};
    }

    const parts: string[] = [];
    if (event.metaKey) {
        parts.push(mac ? 'Cmd' : 'Super');
    }
    if (event.ctrlKey) {
        parts.push('Ctrl');
    }
    if (event.altKey) {
        parts.push('Alt');
    }
    if (event.shiftKey) {
        parts.push('Shift');
    }
    parts.push(key);
    return {kind: 'done', shortcut: parts.join('+')};
}

const DISPLAY_NAMES: Record<string, string> = {
    ARROWUP: 'Up',
    ARROWDOWN: 'Down',
    ARROWLEFT: 'Left',
    ARROWRIGHT: 'Right',
    BACKQUOTE: '`',
    BACKSLASH: '\\',
    BRACKETLEFT: '[',
    BRACKETRIGHT: ']',
    COMMA: ',',
    EQUAL: '=',
    MINUS: '-',
    PERIOD: '.',
    QUOTE: "'",
    SEMICOLON: ';',
    SLASH: '/',
    ESCAPE: 'Esc',
    COMMANDORCONTROL: 'Ctrl',
    CMDORCTRL: 'Ctrl',
    CONTROL: 'Ctrl',
    CTRL: 'Ctrl',
    SHIFT: 'Shift',
    ALT: 'Alt',
    OPTION: 'Alt',
    CMD: 'Cmd',
    COMMAND: 'Cmd',
    SUPER: 'Super',
};

export function shortcutKeys(accelerator: string | null | undefined, mac = isMacPlatform()): string[] {
    const source = accelerator?.trim() || defaultShortcut(mac);
    return source
        .split('+')
        .map((part) => part.trim())
        .filter(Boolean)
        .map((part) => {
            const upper = part.toUpperCase();
            if (mac && (upper === 'COMMANDORCONTROL' || upper === 'CMDORCTRL')) {
                return 'Cmd';
            }
            if (mac && (upper === 'ALT' || upper === 'OPTION')) {
                return 'Option';
            }
            if (/^KEY[A-Z]$/.test(upper)) {
                return upper.slice(3);
            }
            if (/^DIGIT\d$/.test(upper)) {
                return upper.slice(5);
            }
            if (upper.length === 1) {
                return upper;
            }
            return DISPLAY_NAMES[upper] ?? part;
        });
}
