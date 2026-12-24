import os,sys,signal
from PyQt6.QtGui import QGuiApplication
from PyQt6.QtQml import QQmlApplicationEngine
from PyQt6.QtCore import QUrl,QTimer
signal.signal(signal.SIGTERM,lambda *a:app.quit()); app=QGuiApplication(sys.argv); app.setDesktopFileName('org.kde.spectacle')
e=QQmlApplicationEngine(); c=e.rootContext(); c.setContextProperty('OUT',app.screens()[0].name()); c.setContextProperty('FILE',sys.argv[1]); print('output',app.screens()[0].name(),flush=True)
t=QTimer(); t.start(200); t.timeout.connect(lambda:None)
e.load(QUrl.fromLocalFile(os.path.join(os.path.dirname(os.path.abspath(__file__)),'rec.qml'))); sys.exit(app.exec())
