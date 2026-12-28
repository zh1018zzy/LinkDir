package app.linkdir.desktop

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.Settings
import android.webkit.MimeTypeMap
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/// 给 Rust 调用的 Android 共享辅助：选目录、检查权限、拉起前台服务。
object LinkDirHost {
    @Volatile
    private var pickLatch: CountDownLatch? = null

    @Volatile
    private var pickResult: String = ""

    @JvmStatic
    fun deviceName(): String {
        val manufacturer = Build.MANUFACTURER.orEmpty().trim()
        val model = Build.MODEL.orEmpty().trim()
        val name = listOf(manufacturer, model).filter { it.isNotEmpty() }.joinToString(" ")
        return name.ifEmpty { "Android" }
    }

    @JvmStatic
    fun hasAllFilesAccess(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            true
        }
    }

    @JvmStatic
    fun requestAllFilesAccess() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R || hasAllFilesAccess()) {
            return
        }
        val app = LinkDirApp.instance
        val intent = Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION).apply {
            data = Uri.parse("package:${app.packageName}")
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        app.startActivity(intent)
    }

    @JvmStatic
    fun pickFolder(): String {
        if (!hasAllFilesAccess()) {
            requestAllFilesAccess()
            return "error:android_need_all_files"
        }
        val latch = CountDownLatch(1)
        pickLatch = latch
        pickResult = ""
        val intent = Intent(LinkDirApp.instance, LinkDirFolderPickerActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        LinkDirApp.instance.startActivity(intent)
        latch.await(5, TimeUnit.MINUTES)
        pickLatch = null
        return pickResult
    }

    @JvmStatic
    fun finishPick(path: String) {
        pickResult = path
        pickLatch?.countDown()
    }

    @JvmStatic
    fun treeUriToPath(uri: Uri): String? {
        if (!DocumentsContract.isTreeUri(uri)) {
            return null
        }
        val docId = DocumentsContract.getTreeDocumentId(uri)
        val split = docId.split(":", limit = 2)
        if (split.isEmpty()) {
            return null
        }
        val volume = split[0]
        val relative = if (split.size > 1) split[1] else ""
        val root = if (volume.equals("primary", ignoreCase = true)) {
            Environment.getExternalStorageDirectory()
        } else {
            File("/storage/$volume")
        }
        val target = if (relative.isEmpty()) root else File(root, relative)
        return if (target.isDirectory) target.absolutePath else null
    }

    @JvmStatic
    fun startShareService(): String {
        return try {
            requestNoticePermission()
            LinkDirShareService.start(LinkDirApp.instance)
            ""
        } catch (_: Exception) {
            "error:android_share_service_failed"
        }
    }

    @JvmStatic
    fun requestNoticePermission() {
        if (Build.VERSION.SDK_INT < 33) {
            return
        }
        val app = LinkDirApp.instance
        if (app.checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) ==
            android.content.pm.PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        val intent = Intent(app, LinkDirPermissionActivity::class.java).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        app.startActivity(intent)
    }

    @JvmStatic
    fun stopShareService() {
        LinkDirShareService.stop(LinkDirApp.instance)
    }

    @JvmStatic
    fun canInstallPackages(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            LinkDirApp.instance.packageManager.canRequestPackageInstalls()
        } else {
            true
        }
    }

    @JvmStatic
    fun requestInstallPermission() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || canInstallPackages()) {
            return
        }
        val app = LinkDirApp.instance
        val intent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES).apply {
            data = Uri.parse("package:${app.packageName}")
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        app.startActivity(intent)
    }

    @JvmStatic
    fun installApk(path: String): String {
        return try {
            if (!canInstallPackages()) {
                requestInstallPermission()
                return "error:android_need_install_permission"
            }
            val app = LinkDirApp.instance
            val file = File(path)
            if (!file.isFile) {
                return "error:update_download_failed"
            }
            val uri = LinkDirOpenProvider.uriFor(file.canonicalFile)
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, "application/vnd.android.package-archive")
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            app.startActivity(intent)
            ""
        } catch (_: Exception) {
            "error:update_install_failed"
        }
    }

    @JvmStatic
    fun openFile(path: String): String {
        return try {
            val app = LinkDirApp.instance
            val file = File(path)
            if (!file.isFile) {
                return "error:open_path_failed"
            }
            val uri = LinkDirOpenProvider.uriFor(file.canonicalFile)
            val mime = mimeType(file.name)
            val view = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, mime)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            }
            val chooser = Intent.createChooser(view, null).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            }
            app.startActivity(chooser)
            ""
        } catch (_: Exception) {
            "error:android_open_failed"
        }
    }

    @JvmStatic
    fun notifyRoots() {
        val uri = DocumentsContract.buildRootsUri("app.linkdir.desktop.documents")
        LinkDirApp.instance.contentResolver.notifyChange(uri, null)
    }

    private fun mimeType(name: String): String {
        val ext = name.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
    }
}
