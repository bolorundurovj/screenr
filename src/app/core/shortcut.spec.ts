import {describe, expect, it} from 'vitest';
import {captureShortcut, shortcutKeys} from './shortcut';

function key(
    code: string,
    mods: Partial<Pick<KeyboardEvent, 'ctrlKey' | 'altKey' | 'metaKey' | 'shiftKey'>> = {},
) {
    return new KeyboardEvent('keydown', {code, ...mods});
}

describe('captureShortcut', () => {
    it('builds an accelerator from modifiers and the main key', () => {
        expect(captureShortcut(key('KeyR', {ctrlKey: true, shiftKey: true}), false)).toEqual({
            kind: 'done',
            shortcut: 'Ctrl+Shift+R',
        });
        expect(captureShortcut(key('Digit5', {altKey: true}), false)).toEqual({
            kind: 'done',
            shortcut: 'Alt+5',
        });
        expect(captureShortcut(key('F9', {ctrlKey: true}), false)).toEqual({
            kind: 'done',
            shortcut: 'Ctrl+F9',
        });
    });

    it('names the meta key per platform', () => {
        expect(captureShortcut(key('KeyR', {metaKey: true, shiftKey: true}), true)).toEqual({
            kind: 'done',
            shortcut: 'Cmd+Shift+R',
        });
        expect(captureShortcut(key('KeyR', {metaKey: true}), false)).toEqual({
            kind: 'done',
            shortcut: 'Super+R',
        });
    });

    it('keeps waiting while only modifiers are held', () => {
        expect(captureShortcut(key('ControlLeft', {ctrlKey: true}), false)).toEqual({kind: 'pending'});
        expect(captureShortcut(key('ShiftRight', {shiftKey: true}), false)).toEqual({kind: 'pending'});
    });

    it('cancels on a bare Escape', () => {
        expect(captureShortcut(key('Escape'), false)).toEqual({kind: 'cancel'});
    });

    it('refuses keys without Ctrl, Alt or Cmd', () => {
        expect(captureShortcut(key('KeyR'), false).kind).toBe('invalid');
        expect(captureShortcut(key('KeyR', {shiftKey: true}), false).kind).toBe('invalid');
    });

    it('refuses the drawing pen shortcut', () => {
        expect(captureShortcut(key('KeyD', {ctrlKey: true, shiftKey: true}), false).kind).toBe('invalid');
    });
});

describe('shortcutKeys', () => {
    it('splits a saved accelerator into keys', () => {
        expect(shortcutKeys('Ctrl+Shift+R', false)).toEqual(['Ctrl', 'Shift', 'R']);
        expect(shortcutKeys('Cmd+Alt+K', true)).toEqual(['Cmd', 'Option', 'K']);
    });

    it('falls back to the default when nothing is configured', () => {
        expect(shortcutKeys(null, false)).toEqual(['Ctrl', 'Shift', 'R']);
        expect(shortcutKeys('', false)).toEqual(['Ctrl', 'Shift', 'R']);
    });

    it('shows readable names for code-style keys', () => {
        expect(shortcutKeys('ctrl+shift+keyr', false)).toEqual(['Ctrl', 'Shift', 'R']);
        expect(shortcutKeys('Alt+ArrowUp', false)).toEqual(['Alt', 'Up']);
        expect(shortcutKeys('CommandOrControl+Digit2', true)).toEqual(['Cmd', '2']);
    });
});
