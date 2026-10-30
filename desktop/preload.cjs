const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('couchTray', {
  getState: () => ipcRenderer.invoke('tray:state'),
  request: (path, options) => ipcRenderer.invoke('tray:request', path, options),
  chooseFolder: path => ipcRenderer.invoke('tray:folder', path),
  copy: text => ipcRenderer.invoke('tray:copy', text),
  openApp: () => ipcRenderer.invoke('tray:open'),
  onState: callback => {
    const listener = (_event, state) => callback(state);
    ipcRenderer.on('tray:changed', listener);
    return () => ipcRenderer.removeListener('tray:changed', listener);
  },
});
