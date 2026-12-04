file-16.png is Qt's own (qtbase/src/widgets/styles/images/file-16.png, Qt 6.10.3, LGPL-3.0 as
part of Qt). QTextImageHandler draws it in place of an image that does not load, as
`:/qt-project.org/styles/commonstyle/images/file-16.png`, a resource of Qt6Widgets.dll
(client/src/epub/draw.rs). The app loads that DLL at startup: main.qml:241 sets the window's
menuBar to DesktopMenuBar, whose module client.desktop.menu imports Qt.labs.platform at file
level, so labsplatformplugin.dll loads Qt6LabsPlatform.dll, which imports Qt6Widgets.dll
(read from the QML and the DLL import tables, not from a running app).
