// The Ubuntu AppIndicators extension opens the menu on a left click and does not tell the app
// which button was used. This catches the left click on the Resguard item before it gets there.
// Everything else, including the right click, stays as it is.
//
// It also draws high values in colour, because the text of a taskbar item has none. Resguard puts invisible signs around
// them (see src/sample.rs): start, text for a taskbar without colours, U+2062, value, U+2064.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

function isResguard(actor) {
    for (; actor; actor = actor.get_parent()) {
        if (actor._indicator)
            return actor._indicator.id === 'resguard';
    }
    return false;
}

// GNOME 45 has the older name.
const ADDED = GObject.signal_lookup('child-added', Clutter.Actor.$gtype) ? 'child-added' : 'actor-added';
const COLORS = {'\u2061': '#ffb43d', '\u2063': '#ff6b6b'};
const HIGH = /([\u2061\u2063])[^\u2062]*\u2062([^\u2064]*)\u2064/g;

function paint(text) {
    const label = text.get_text();
    if (!label.includes('\u2062'))
        return;
    // U+2062 is gone afterwards, so this does not run again for the own change. The other signs stay: without them the next
    // text could be equal to this one, and St would leave the colour where it is.
    text.set_markup(GLib.markup_escape_text(label, -1).replace(HIGH,
        (_all, sign, value) => `${sign}<span foreground="${COLORS[sign]}">${value}</span>\u2064`));
}

function sendLeftClick() {
    const path = GLib.build_filenamev([GLib.get_user_runtime_dir(), 'resguard.sock']);
    new Gio.SocketClient().connect_async(Gio.UnixSocketAddress.new(path), null, (client, result) => {
        try {
            const connection = client.connect_finish(result);
            connection.get_output_stream().write_all('left-click', null);
            connection.close(null);
        } catch (e) {
            console.warn(`Resguard: click not sent: ${e.message}`);
        }
    });
}

export default class Resguard extends Extension {
    enable() {
        this._watched = new Map();
        for (const box of [Main.panel._leftBox, Main.panel._centerBox, Main.panel._rightBox]) {
            this._watch(box, ADDED, () => this._findItems());
        }
        this._findItems();
        this._handler = Main.panel.connect('captured-event', (_panel, event) => {
            const type = event.type();
            if ((type !== Clutter.EventType.BUTTON_PRESS && type !== Clutter.EventType.BUTTON_RELEASE) ||
                event.get_button() !== Clutter.BUTTON_PRIMARY ||
                !isResguard(global.stage.get_event_actor(event)))
                return Clutter.EVENT_PROPAGATE;
            if (type === Clutter.EventType.BUTTON_PRESS) {
                // An open menu closes, as with every other click outside of it.
                Main.panel.menuManager.activeMenu?.close();
                sendLeftClick();
            }
            return Clutter.EVENT_STOP;
        });
    }

    disable() {
        Main.panel.disconnect(this._handler);
        this._handler = null;
        for (const [object, ids] of this._watched)
            ids.forEach(id => object.disconnect(id));
        this._watched = null;
    }

    // One signal of an object that may be gone before the extension is.
    _watch(object, signal, action) {
        if (this._watched.has(object))
            return;
        this._watched.set(object, [
            object.connect(signal, action),
            object.connect('destroy', () => this._watched?.delete(object)),
        ]);
    }

    _findItems() {
        for (const item of Object.values(Main.panel.statusArea)) {
            if (!item?._indicator || !item._box)
                continue;
            // The text is added later than the item, and again after it was empty.
            this._watch(item._box, ADDED, () => this._findText(item));
            this._findText(item);
        }
    }

    _findText(item) {
        const text = item._label?.clutter_text;
        if (!text || !isResguard(item))
            return;
        this._watch(text, 'notify::text', () => paint(text));
        paint(text);
    }
}
