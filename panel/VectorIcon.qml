import QtQuick

Canvas {
    required property string symbol
    required property color tint
    implicitWidth: 21
    implicitHeight: 21
    antialiasing: true
    onSymbolChanged: requestPaint()
    onTintChanged: requestPaint()
    onVisibleChanged: if (visible) requestPaint()

    onPaint: {
        const c = getContext("2d");
        c.reset();
        c.clearRect(0, 0, width, height);
        c.scale(width / 24, height / 24);
        c.lineWidth = 2;
        c.lineCap = "round";
        c.lineJoin = "round";
        c.strokeStyle = c.fillStyle = tint;
        c.beginPath();
        switch (symbol) {
        case "close":
            c.moveTo(5, 5);
            c.lineTo(19, 19);
            c.moveTo(19, 5);
            c.lineTo(5, 19);
            break;
        case "content_copy":
            c.roundedRect(8, 6, 12, 15, 2, 2);
            c.moveTo(4, 17);
            c.lineTo(4, 4);
            c.quadraticCurveTo(4, 2, 6, 2);
            c.lineTo(16, 2);
            break;
        case "check":
            c.moveTo(4, 12);
            c.lineTo(9, 17);
            c.lineTo(20, 6);
            break;
        case "arrow_upward":
            c.moveTo(5, 11);
            c.lineTo(12, 4);
            c.lineTo(19, 11);
            c.moveTo(12, 4);
            c.lineTo(12, 20);
            break;
        case "mic":
        case "mic_off":
            c.roundedRect(10, 3, 4, 10, 2, 2);
            c.moveTo(19, 10);
            c.arc(12, 10, 7, 0, Math.PI);
            c.moveTo(12, 17);
            c.lineTo(12, 21);
            c.stroke();
            if (symbol === "mic_off") {
                c.beginPath();
                c.moveTo(3, 3);
                c.lineTo(21, 21);
                c.globalCompositeOperation = "destination-out";
                c.lineWidth = 5;
                c.stroke();
                c.globalCompositeOperation = "source-over";
                c.lineWidth = 2;
                c.stroke();
            }
            return;
        case "stop_circle":
            c.arc(12, 12, 9.5, 0, 2 * Math.PI);
            c.fillRect(8.5, 8.5, 7, 7);
            break;
        }
        c.stroke();
    }
}
