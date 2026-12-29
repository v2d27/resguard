// The Ubuntu AppIndicators extension opens the menu on a left click and does not tell the app
// which button was used. This catches the left click on the Resguard item before it gets there.
// Everything else, including the right click, stays as it is.

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

function isResguard(actor) {
    for (; actor; actor = actor.get_parent()) {
        if (actor._indicator)
            return actor._indicator.id === 'resguard';
    }
    return false;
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

export default class ResguardClicks extends Extension {
    enable() {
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
    }
}
