pragma ComponentBehavior: Bound

import QtQuick
import "../panel"

Window {
    id: test
    width: 21 * 7
    height: 21
    visible: true
    property int painted: 0
    property string microphone: ""
    onPaintedChanged: if (painted === 7) Qt.callLater(verify)

    Row {
        Repeater {
            id: icons
            model: ["close", "content_copy", "check", "arrow_upward", "mic", "mic_off", "stop_circle"]
            VectorIcon {
                required property string modelData
                required property int index
                property bool ready: false
                symbol: modelData
                tint: index % 2 ? "red" : "blue"
                onPainted: {
                    if (!ready) test.painted++;
                    else if (index === 5 && symbol === "mic") Qt.callLater(test.verify);
                    ready = true;
                }
            }
        }
    }

    function verify(): void {
        const masks = [];
        for (let n = 0; n < icons.count; n++) {
            const icon = icons.itemAt(n) as VectorIcon;
            const rgba = icon.getContext("2d").getImageData(0, 0, 21, 21).data;
            let mask = "";
            let solid = 0;
            let edge = 0;
            for (let i = 0; i < rgba.length; i += 4) {
                const alpha = rgba[i + 3];
                mask += alpha > 127 ? "1" : "0";
                if (alpha > 240) {
                    if (rgba[i + (n % 2 ? 0 : 2)] < 240) return Qt.exit(10 + n);
                    solid++;
                } else if (alpha > 0) {
                    edge++;
                }
            }
            if (solid < 8 || edge < 8) return Qt.exit(20 + n);
            if (n === 5 && microphone) return Qt.exit(mask === microphone ? 0 : 30);
            if (masks.indexOf(mask) >= 0) return Qt.exit(40 + n);
            masks.push(mask);
        }
        microphone = masks[4];
        (icons.itemAt(5) as VectorIcon).symbol = "mic";
    }
}
