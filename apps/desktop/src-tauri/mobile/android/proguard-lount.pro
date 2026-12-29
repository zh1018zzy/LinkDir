# 正式包会压缩和混淆未引用的 Java/Kotlin 代码。
# Rust 通过固定类名和方法名调用这些入口，名字被删掉后，
# 连接成功去通知系统、或打开文件时，JNI 查找失败，进程会直接退出。
# 共享码已经写进本地，所以重新打开应用会显示已连接。

-keep class app.lount.desktop.LountApp { *; }
-keep class app.lount.desktop.LountHost { *; }
-keep class app.lount.desktop.LountNative { *; }
-keep class app.lount.desktop.LountDocumentsProvider { *; }
-keep class app.lount.desktop.LountOpenProvider { *; }
-keep class app.lount.desktop.LountShareService { *; }
-keep class app.lount.desktop.LountFolderPickerActivity { *; }
-keep class app.lount.desktop.LountPermissionActivity { *; }

-keepclassmembers class app.lount.desktop.LountNative {
    native <methods>;
}
