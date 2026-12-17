"""Cartella Link: a local server that adds the files sent by Cartella to the project.

Protocol: one JSON object per line, {"paths": ["/path/a.tif", "/path/b.gpkg"]}.
The server name is per user; on Linux/macOS it is a socket in $XDG_RUNTIME_DIR (or the
temporary folder), on Windows a named pipe. Cartella uses exactly the same names.
"""

import getpass
import json
import os
import re
import sys
import tempfile

from qgis.core import (
    QgsProject,
    QgsProviderRegistry,
    QgsProviderSublayerDetails,
    QgsRasterLayer,
    QgsVectorLayer,
)
from qgis.PyQt.QtNetwork import QLocalServer


def server_name():
    user = re.sub(r"[^A-Za-z0-9_-]", "_", getpass.getuser() or "user")
    name = "cartella-qgis-" + user
    if sys.platform.startswith("win"):
        return name  # named pipe \\.\pipe\<name>
    base = os.environ.get("XDG_RUNTIME_DIR") or tempfile.gettempdir()
    return os.path.join(base, name + ".sock")


class CartellaLink:
    def __init__(self, iface):
        self.iface = iface
        self.server = None
        self.buffers = {}

    # ------------------------------------------------------------------ plugin API
    def initGui(self):
        self.server = QLocalServer()
        name = server_name()
        QLocalServer.removeServer(name)  # stale socket from a crashed session
        self.server.setSocketOptions(QLocalServer.UserAccessOption)
        if not self.server.listen(name):
            self.iface.messageBar().pushWarning(
                "Cartella Link", "Cannot listen on {}: {}".format(name, self.server.errorString())
            )
            return
        self.server.newConnection.connect(self._on_connection)

    def unload(self):
        if self.server is not None:
            self.server.close()
            QLocalServer.removeServer(server_name())
            self.server = None

    # ------------------------------------------------------------------ IPC
    def _on_connection(self):
        while self.server.hasPendingConnections():
            sock = self.server.nextPendingConnection()
            self.buffers[id(sock)] = b""
            sock.readyRead.connect(lambda s=sock: self._read(s))
            sock.disconnected.connect(lambda s=sock: self._finish(s))

    def _read(self, sock):
        self.buffers[id(sock)] = self.buffers.get(id(sock), b"") + bytes(sock.readAll())
        data = self.buffers[id(sock)]
        while b"\n" in data:
            line, data = data.split(b"\n", 1)
            self._handle(line)
        self.buffers[id(sock)] = data

    def _finish(self, sock):
        self._read(sock)
        rest = self.buffers.pop(id(sock), b"")
        if rest.strip():
            self._handle(rest)
        sock.deleteLater()

    def _handle(self, line):
        try:
            msg = json.loads(line.decode("utf-8"))
        except ValueError:
            return
        paths = msg.get("paths") or []
        added = 0
        for p in paths:
            added += self._add(p)
        win = self.iface.mainWindow()
        if win.isMinimized():
            win.showNormal()
        win.raise_()
        win.activateWindow()
        if added:
            self.iface.messageBar().pushSuccess(
                "Cartella", "Added {} layer(s)".format(added)
            )
        elif paths:
            self.iface.messageBar().pushWarning(
                "Cartella", "Could not load: {}".format(", ".join(paths))
            )

    # ------------------------------------------------------------------ layers
    def _add(self, path):
        project = QgsProject.instance()
        n = 0
        if "|layername=" in path:
            # one layer of a GeoPackage / multi-layer file
            name = path.split("|layername=", 1)[1].split("|")[0]
            lyr = QgsVectorLayer(path, name, "ogr")
            if lyr.isValid():
                project.addMapLayer(lyr)
                return 1
            return 0
        try:
            subs = QgsProviderRegistry.instance().querySublayers(path)
        except Exception:  # older QGIS
            subs = []
        if subs:
            opts = QgsProviderSublayerDetails.LayerOptions(project.transformContext())
            for s in subs:
                lyr = s.toLayer(opts)
                if lyr is not None and lyr.isValid():
                    project.addMapLayer(lyr)
                    n += 1
            if n:
                return n
        base = os.path.splitext(os.path.basename(path))[0]
        lyr = QgsRasterLayer(path, base)
        if not lyr.isValid():
            lyr = QgsVectorLayer(path, base, "ogr")
        if lyr.isValid():
            project.addMapLayer(lyr)
            return 1
        return 0
