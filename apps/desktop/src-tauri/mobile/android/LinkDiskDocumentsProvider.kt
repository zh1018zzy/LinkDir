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
import java.io.FileNotFoundException
import java.util.UUID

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
        row.add(
            DocumentsContract.Root.COLUMN_FLAGS,
            DocumentsContract.Root.FLAG_SUPPORTS_CREATE or DocumentsContract.Root.FLAG_SUPPORTS_IS_CHILD,
        )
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
        val json = LinkDiskNative.listJson(parentDocumentId) ?: throw FileNotFoundException(parentDocumentId)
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
        val file = cacheFile(context.cacheDir, "linkdisk-open", documentId)
        file.parentFile?.mkdirs()
        if (LinkDiskNative.readTo(documentId, file.absolutePath) != 0) {
            throw FileNotFoundException(documentId)
        }
        val parsed = ParcelFileDescriptor.parseMode(mode)
        val writable = mode.contains("w")
        return ParcelFileDescriptor.open(file, parsed, Handler(Looper.getMainLooper())) {
            if (writable && LinkDiskNative.writeFrom(file.absolutePath, documentId) != 0) {
                throw java.io.IOException("write-back failed: $documentId")
            }
            notifyPath(documentId)
        }
    }

    override fun createDocument(parentDocumentId: String, mimeType: String, displayName: String): String {
        val path = if (parentDocumentId.isEmpty()) displayName else "$parentDocumentId/$displayName"
        if (mimeType == DocumentsContract.Document.MIME_TYPE_DIR) {
            if (LinkDiskNative.mkdir(path) != 0) {
                throw FileNotFoundException(path)
            }
            notifyPath(parentDocumentId)
            return path
        }
        val context = context ?: throw FileNotFoundException(path)
        val file = cacheFile(context.cacheDir, "linkdisk-create", path)
        file.parentFile?.mkdirs()
        file.writeBytes(ByteArray(0))
        if (LinkDiskNative.writeFrom(file.absolutePath, path) != 0) {
            throw FileNotFoundException(path)
        }
        notifyPath(parentDocumentId)
        notifyPath(path)
        return path
    }

    override fun deleteDocument(documentId: String) {
        if (LinkDiskNative.unlink(documentId) != 0) {
            throw FileNotFoundException(documentId)
        }
        notifyPath(documentId.substringBeforeLast('/', ""))
        notifyPath(documentId)
    }

    override fun renameDocument(documentId: String, displayName: String): String {
        val parent = documentId.substringBeforeLast('/', "")
        val dest = if (parent.isEmpty() || parent == documentId) displayName else "$parent/$displayName"
        if (LinkDiskNative.rename(documentId, dest) != 0) {
            throw FileNotFoundException(documentId)
        }
        notifyPath(parent)
        notifyPath(documentId)
        notifyPath(dest)
        return dest
    }

    override fun getDocumentType(documentId: String): String {
        return if (documentId.isEmpty() || isDirectory(documentId)) {
            DocumentsContract.Document.MIME_TYPE_DIR
        } else {
            "application/octet-stream"
        }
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
            documentFlags(id, isDir),
        )
    }

    private fun documentFlags(id: String, isDir: Boolean): Int {
        if (id.isEmpty()) {
            return DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE
        }
        return if (isDir) {
            DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE or
                DocumentsContract.Document.FLAG_SUPPORTS_DELETE or
                DocumentsContract.Document.FLAG_SUPPORTS_RENAME
        } else {
            DocumentsContract.Document.FLAG_SUPPORTS_WRITE or
                DocumentsContract.Document.FLAG_SUPPORTS_DELETE or
                DocumentsContract.Document.FLAG_SUPPORTS_RENAME
        }
    }

    private fun cacheFile(cacheDir: File, folder: String, documentId: String): File {
        val safe = if (documentId.isEmpty()) "root" else documentId.replace('/', '_')
        return File(File(cacheDir, folder), "$safe-${UUID.randomUUID()}")
    }

    private fun notifyPath(documentId: String) {
        val resolver = context?.contentResolver ?: return
        val uri = DocumentsContract.buildDocumentUri(AUTHORITY, documentId)
        resolver.notifyChange(uri, null)
        resolver.notifyChange(DocumentsContract.buildChildDocumentsUri(AUTHORITY, documentId), null)
    }

    companion object {
        private const val AUTHORITY = "app.linkdisk.desktop.documents"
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
