import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import "file:///usr/share/omarchy/shell/plugins/osd/OsdModel.js" as OsdModel

// Stands in for Omarchy's on-screen display and hands it all to omarchy-island.
// The manifest's clonedFrom is what routes the shell's own calls here: the
// volume, brightness and media keys summon "omarchy.osd" inside the shell, and
// only commands such as omarchy-osd come through the IPC target below.
Item {
  id: root

  property bool opened: false

  function send(message) {
    if (!island.connected) return false
    island.write(JSON.stringify(message) + "\n")
    island.flush()
    return true
  }

  function open(payloadJson) {
    var p
    try {
      p = JSON.parse(payloadJson || "{}")
    } catch (error) {
      return false
    }
    var text = function(value, fallback) { return value === undefined ? fallback : String(value) }
    var port = p.audioSink ? PulseAudio.ports[p.audioSink] : PulseAudio.defaultPort
    var osd = OsdModel.stateForShow(p.icon || "", p.message || "", text(p.value, ""), text(p.max, "100"),
      p.progressText || "", text(p.duration, "1200"), I18n.formatNumber, port)
    return send({
      "do": "osd", "icon": osd.icon, "message": osd.message, "duration": osd.duration,
      "progress": osd.hasProgress ? osd.value / osd.maxValue : null
    })
  }

  function close() { send({ "do": "hide-osd" }) }

  Socket {
    id: island
    path: Quickshell.env("XDG_RUNTIME_DIR") + "/omarchy-island.sock"
    connected: true
    // The island drops connections that say nothing. A shell that just connected shows no OSD.
    onConnectedChanged: if (connected) root.close()
  }

  // Runs only while the island is away, to find it again.
  Timer {
    interval: 2000
    repeat: true
    running: !island.connected
    onTriggered: island.connected = true
  }

  ShellIpc {
    target: "osd"
    function show(payloadJson: string): string { return root.open(payloadJson) ? "ok" : "not shown: " + payloadJson }
    function close(): string { root.close(); return "ok" }
    function ping(): string { return "ok" }
  }
}
