# 正式包会压缩和混淆未引用的 Java/Kotlin 代码。
# Rust 通过固定类名和方法名调用这些入口，名字被删掉后，
# 连接成功去通知系统、或打开文件时，JNI 查找失败，进程会直接退出。
# 邀请码已经写进本地，所以重新打开应用会显示已连接。

-keep class app.linkdir.desktop.LinkDirApp { *; }
-keep class app.linkdir.desktop.LinkDirHost { *; }
-keep class app.linkdir.desktop.LinkDirNative { *; }
-keep class app.linkdir.desktop.LinkDirDocumentsProvider { *; }
-keep class app.linkdir.desktop.LinkDirOpenProvider { *; }
-keep class app.linkdir.desktop.LinkDirShareService { *; }
-keep class app.linkdir.desktop.LinkDirFolderPickerActivity { *; }
-keep class app.linkdir.desktop.LinkDirPermissionActivity { *; }

-keepclassmembers class app.linkdir.desktop.LinkDirNative {
    native <methods>;
}
