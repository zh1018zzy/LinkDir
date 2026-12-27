package app.linkdisk.desktop

import android.database.Cursor
import android.database.MatrixCursor
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsProvider
import org.json.JSONArray
import java.io.File

class LinkDiskDocumentsProvider : DocumentsProvider() {
    override fun onCreate(): Boolean {
        val context = context ?: return false
        System.loadLibrary("linkdisk_desktop_lib")
        LinkDiskNative.setStorage(context.filesDir.absolutePath)
        LinkDiskNative.restore()
        return true
    }

    override fun queryRoots(projection: Array<out String>?): Cursor {
        val cursor = MatrixCursor(projection ?: ROOT_COLUMNS)
        val row = cursor.newRow()
        row.add(DocumentsContract.Root.COLUMN_ROOT_ID, "linkdisk")
        row.add(DocumentsContract.Root.COLUMN_DOCUMENT_ID, "")
        row.add(DocumentsContract.Root.COLUMN_TITLE, displayName())
        row.add(DocumentsContract.Root.COLUMN_FLAGS, DocumentsContract.Root.FLAG_SUPPORTS_CREATE)
        row.add(DocumentsContract.Root.COLUMN_MIME_TYPES, "*/*")
        return cursor
    }

    override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor {
        val cursor = MatrixCursor(projection ?: DOCUMENT_COLUMNS)
        addDocument(cursor, documentId, if (documentId.isEmpty()) displayName() else documentId.substringAfterLast('/'), documentId.isEmpty() || isDirectory(documentId))
        return cursor
    }

    override fun queryChildDocuments(
        parentDocumentId: String,
        projection: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        val cursor = MatrixCursor(projection ?: DOCUMENT_COLUMNS)
        val json = LinkDiskNative.listJson(parentDocumentId) ?: return cursor
        val entries = JSONArray(json)
        for (index in 0 until entries.length()) {
            val entry = entries.getJSONObject(index)
            addDocument(
                cursor,
                entry.getString("path"),
                entry.getString("name"),
                entry.getBoolean("isDir"),
                entry.optLong("size"),
                entry.optLong("modifiedUnixMs"),
            )
        }
        return cursor
    }

    override fun openDocument(
        documentId: String,
        mode: String,
        signal: CancellationSignal?,
    ): ParcelFileDescriptor {
        val context = context ?: error("missing context")
        val file = File(context.cacheDir, "linkdisk-open/${documentId.hashCode()}")
        file.parentFile?.mkdirs()
        if (LinkDiskNative.readTo(documentId, file.absolutePath) != 0) {
            file.writeBytes(ByteArray(0))
        }
        val parsed = ParcelFileDescriptor.parseMode(mode)
        return ParcelFileDescriptor.open(file, parsed, Handler(Looper.getMainLooper())) {
            if (mode.contains("w")) {
                LinkDiskNative.writeFrom(file.absolutePath, documentId)
            }
        }
    }

    override fun createDocument(parentDocumentId: String, mimeType: String, displayName: String): String {
        val path = if (parentDocumentId.isEmpty()) displayName else "$parentDocumentId/$displayName"
        if (mimeType == DocumentsContract.Document.MIME_TYPE_DIR) {
            LinkDiskNative.mkdir(path)
            return path
        }
        val context = context ?: return path
        val file = File(context.cacheDir, "linkdisk-create/${path.hashCode()}")
        file.parentFile?.mkdirs()
        file.writeBytes(ByteArray(0))
        LinkDiskNative.writeFrom(file.absolutePath, path)
        return path
    }

    override fun deleteDocument(documentId: String) {
        LinkDiskNative.unlink(documentId)
    }

    private fun isDirectory(documentId: String): Boolean {
        if (documentId.isEmpty()) return true
        val parent = documentId.substringBeforeLast('/', "")
        val json = LinkDiskNative.listJson(parent) ?: return false
        val entries = JSONArray(json)
        for (index in 0 until entries.length()) {
            val entry = entries.getJSONObject(index)
            if (entry.getString("path") == documentId) return entry.getBoolean("isDir")
        }
        return false
    }

    private fun addDocument(
        cursor: MatrixCursor,
        id: String,
        name: String,
        isDir: Boolean,
        size: Long = 0,
        modified: Long = 0,
    ) {
        val row = cursor.newRow()
        row.add(DocumentsContract.Document.COLUMN_DOCUMENT_ID, id)
        row.add(DocumentsContract.Document.COLUMN_DISPLAY_NAME, name)
        row.add(
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            if (isDir) DocumentsContract.Document.MIME_TYPE_DIR else "application/octet-stream",
        )
        row.add(DocumentsContract.Document.COLUMN_SIZE, size)
        row.add(DocumentsContract.Document.COLUMN_LAST_MODIFIED, modified)
        row.add(
            DocumentsContract.Document.COLUMN_FLAGS,
            if (isDir) DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE else DocumentsContract.Document.FLAG_SUPPORTS_WRITE,
        )
    }

    companion object {
        private val ROOT_COLUMNS = arrayOf(
            DocumentsContract.Root.COLUMN_ROOT_ID,
            DocumentsContract.Root.COLUMN_DOCUMENT_ID,
            DocumentsContract.Root.COLUMN_TITLE,
            DocumentsContract.Root.COLUMN_FLAGS,
            DocumentsContract.Root.COLUMN_MIME_TYPES,
        )
        private val DOCUMENT_COLUMNS = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
            DocumentsContract.Document.COLUMN_LAST_MODIFIED,
            DocumentsContract.Document.COLUMN_FLAGS,
        )
    }

    private fun displayName(): String {
        val language = context?.resources?.configuration?.locales?.get(0)?.language
            ?: java.util.Locale.getDefault().language
        return if (language.startsWith("zh")) "连盘" else "LinkDisk"
    }
}
