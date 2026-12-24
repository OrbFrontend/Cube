"""Logs KWin's active window changes with KWin's own clock."""
import json,sys,time,os,dbus,dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib
DBusGMainLoop(set_as_default=True); bus=dbus.SessionBus(); name=dbus.service.BusName('lab.focus',bus)
class O(dbus.service.Object):
    @dbus.service.method('lab.focus',in_signature='s')
    def Put(self,s):
        d=json.loads(s); d['recv']=time.time(); print(json.dumps(d),flush=True)
o=O(bus,'/f'); js=os.environ['LAB']+'/focus.js'
open(js,'w').write('''function r(w){callDBus("lab.focus","/f","lab.focus","Put",JSON.stringify({t:Date.now()/1000,ev:"focus",pid:w?w.pid:null,cap:w?String(w.caption):null}));}
workspace.windowActivated.connect(r);
workspace.windowRemoved.connect(function(w){callDBus("lab.focus","/f","lab.focus","Put",JSON.stringify({t:Date.now()/1000,ev:"removed",pid:w.pid,cap:String(w.caption)}));});
r(workspace.activeWindow);''')
s=dbus.Interface(bus.get_object('org.kde.KWin','/Scripting'),'org.kde.kwin.Scripting')
i=s.loadScript(js,'labfocus%d'%os.getpid(),signature='ss'); dbus.Interface(bus.get_object('org.kde.KWin','/Scripting/Script%d'%i),'org.kde.kwin.Script').run()
GLib.MainLoop().run()
