const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('setup', {
  defaults: () => ipcRenderer.invoke('setup:defaults'),
  save: (form) => ipcRenderer.invoke('setup:save', form),
  pickFile: () => ipcRenderer.invoke('setup:pick'),
});
