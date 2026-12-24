import QtQuick
import org.kde.taskmanager as TM
import org.kde.pipewire.record as R
QtObject {
  id: o
  property var req: TM.ScreencastingRequest { outputName: OUT; onNodeIdChanged: { console.log("node", nodeId); if (nodeId > 0) { rec.nodeId = nodeId; rec.start(); } } }
  property var rec: R.PipeWireRecord { id: rec; encoder: R.PipeWireRecord.VP9; output: FILE; onStateChanged: console.log("state", state); onErrorFound: e => console.log("error", e) }
}
