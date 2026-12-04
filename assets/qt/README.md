file-16.png is Qt's own (qtbase/src/widgets/styles/images/file-16.png, Qt 6.10.3, LGPL-3.0 as
part of Qt). QTextImageHandler draws it in place of an image that does not load, as
`:/qt-project.org/styles/commonstyle/images/file-16.png`, a resource of Qt6Widgets.dll, which
the app loads through Qt6LabsPlatform.dll (client/src/epub/draw.rs).
