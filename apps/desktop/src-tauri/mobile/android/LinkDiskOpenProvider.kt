package app.linkdisk.desktop

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.webkit.MimeTypeMap
import java.io.File
import java.io.FileNotFoundException

/// 把应用缓存里的文件转成其他应用能打开的 content URI。
class LinkDiskOpenProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        val file = fileFor(uri) ?: throw FileNotFoundException(uri.toString())
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.parseMode(mode))
    }

    override fun getType(uri: Uri): String {
        val name = fileFor(uri)?.name ?: return "application/octet-stream"
        val ext = name.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? = null

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int = 0

    private fun fileFor(uri: Uri): File? {
        val path = uri.getQueryParameter("path") ?: return null
        val file = File(path).canonicalFile
        val roots = allowedRoots()
        if (roots.none { root -> file.path == root.path || file.path.startsWith(root.path + File.separator) }) {
            return null
        }
        return if (file.isFile) file else null
    }

    private fun allowedRoots(): List<File> {
        val context = context ?: return emptyList()
        return listOfNotNull(
            context.cacheDir,
            context.filesDir,
            context.externalCacheDir,
            File(System.getProperty("java.io.tmpdir") ?: context.cacheDir.absolutePath),
        ).map { it.canonicalFile }
    }

    companion object {
        const val AUTHORITY = "app.linkdisk.desktop.open"

        fun uriFor(file: File): Uri {
            return Uri.Builder()
                .scheme("content")
                .authority(AUTHORITY)
                .appendPath("file")
                .appendQueryParameter("path", file.absolutePath)
                .build()
        }
    }
}
