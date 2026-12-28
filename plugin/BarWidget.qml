import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Ui

// Blank space beside the clock, as wide as omarchy-island needs, so the widgets
// next to it slide aside when the island grows. One goes on each side of the
// clock, told apart by the "side" setting ("start" or "end").
BarWidget {
  id: root
  moduleName: "io.github.dhrubadc1.omarchy-island"

  readonly property string side: setting("side", "end")
  property int room: 0
  // The plugin was added but its install.sh has not been run yet.
  property bool unfinished: false
  // The clock's own padding already covers this much of the island.
  readonly property int clockPadding: Style.space(5)

  implicitWidth: finish.visible ? finish.implicitWidth : vertical ? barSize : Math.max(0, room - clockPadding)
  implicitHeight: finish.visible ? finish.implicitHeight : barSize

  Behavior on implicitWidth {
    NumberAnimation { duration: Style.duration(260); easing.type: Easing.Bezier; easing.bezierCurve: Style.easeOut }
  }

  Socket {
    id: island
    path: Quickshell.env("XDG_RUNTIME_DIR") + "/omarchy-island.sock"
    connected: true
    onConnectedChanged: {
      if (connected) {
        root.unfinished = false
        write('{"do":"bar"}\n')
        flush()
      } else {
        root.room = 0
      }
    }
    parser: SplitParser {
      onRead: function(line) {
        try {
          root.room = Math.max(0, Math.min(400, Number(JSON.parse(line)[root.side]) || 0))
        } catch (error) {
          console.warn("island sent " + line)
        }
      }
    }
  }

  // Runs only while the island is away, to find it again.
  Timer {
    interval: 2000
    repeat: true
    running: !island.connected
    onTriggered: island.connected = true
  }

  Process {
    command: ["test", "-x", Quickshell.env("HOME") + "/.local/bin/omarchy-island"]
    running: true
    onExited: function(exitCode) { root.unfinished = exitCode !== 0 }
  }

  WidgetButton {
    id: finish
    visible: root.unfinished && root.side === "end"
    anchors.fill: parent
    bar: root.bar
    text: "󰇚 Set up island"
    tooltipText: "Finish installing Omarchy Island"
    onPressed: function() {
      var script = decodeURIComponent(String(Qt.resolvedUrl("../install.sh")).replace(/^file:\/\//, ""))
      Quickshell.execDetached(["omarchy-launch-floating-terminal-with-presentation", Util.shellQuote(script)])
    }
  }
}
