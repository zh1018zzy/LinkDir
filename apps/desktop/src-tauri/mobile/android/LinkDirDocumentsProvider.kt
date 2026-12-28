package app.linkdir.desktop

import android.database.Cursor
import android.database.MatrixCursor
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsProvider
import android.webkit.MimeTypeMap
import org.json.JSONArray
import java.io.File
import java.io.FileNotFoundException
import java.util.UUID

class LinkDirDocumentsProvider : DocumentsProvider() {
    override fun onCreate(): Boolean {
        val context = context ?: return false
        System.loadLibrary("linkdir_desktop_lib")
        LinkDirNative.setStorage(context.filesDir.absolutePath)
        LinkDirNative.restore()
        return true
    }

    override fun queryRoots(projection: Array<out String>?): Cursor {
        val cursor = MatrixCursor(projection ?: ROOT_COLUMNS)
        val row = cursor.newRow()
        row.add(DocumentsContract.Root.COLUMN_ROOT_ID, "linkdir")
        row.add(DocumentsContract.Root.COLUMN_DOCUMENT_ID, ROOT_DOC)
        row.add(DocumentsContract.Root.COLUMN_TITLE, displayName())
        row.add(DocumentsContract.Root.COLUMN_SUMMARY, rootSummary())
        val rootFlags = DocumentsContract.Root.FLAG_SUPPORTS_IS_CHILD or
            if (isWritable()) DocumentsContract.Root.FLAG_SUPPORTS_CREATE else 0
        row.add(DocumentsContract.Root.COLUMN_FLAGS, rootFlags)
        row.add(DocumentsContract.Root.COLUMN_MIME_TYPES, "*/*")
        row.add(DocumentsContract.Root.COLUMN_ICON, context?.applicationInfo?.icon ?: 0)
        return cursor
    }

    override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor {
        val cursor = MatrixCursor(projection ?: DOCUMENT_COLUMNS)
        val remote = remotePath(documentId)
        val isDir = remote.isEmpty() || isDirectory(remote)
        val name = if (remote.isEmpty()) displayName() else remote.substringAfterLast('/')
        addDocument(cursor, if (remote.isEmpty()) ROOT_DOC else remote, name, isDir)
        return cursor
    }

    override fun queryChildDocuments(
        parentDocumentId: String,
        projection: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        val cursor = MatrixCursor(projection ?: DOCUMENT_COLUMNS)
        val json = LinkDirNative.listJson(remotePath(parentDocumentId)) ?: return cursor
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
        val remote = remotePath(documentId)
        val file = cacheFile(context.cacheDir, "linkdir-open", remote)
        file.parentFile?.mkdirs()
        if (LinkDirNative.readTo(remote, file.absolutePath) != 0) {
            throw FileNotFoundException(remote)
        }
        val parsed = ParcelFileDescriptor.parseMode(mode)
        val writable = mode.contains("w")
        if (writable && !isWritable()) {
            throw FileNotFoundException("read_only")
        }
        return ParcelFileDescriptor.open(file, parsed, Handler(Looper.getMainLooper())) {
            if (writable && LinkDirNative.writeFrom(file.absolutePath, remote) != 0) {
                throw java.io.IOException("write-back failed: $remote")
            }
            notifyPath(remote)
        }
    }

    override fun createDocument(parentDocumentId: String, mimeType: String, displayName: String): String {
        if (!isWritable()) throw FileNotFoundException("read_only")
        val parent = remotePath(parentDocumentId)
        val path = if (parent.isEmpty()) displayName else "$parent/$displayName"
        if (mimeType == DocumentsContract.Document.MIME_TYPE_DIR) {
            if (LinkDirNative.mkdir(path) != 0) {
                throw FileNotFoundException(path)
            }
            notifyPath(parent)
            return path
        }
        val context = context ?: throw FileNotFoundException(path)
        val file = cacheFile(context.cacheDir, "linkdir-create", path)
        file.parentFile?.mkdirs()
        file.writeBytes(ByteArray(0))
        if (LinkDirNative.writeFrom(file.absolutePath, path) != 0) {
            throw FileNotFoundException(path)
        }
        notifyPath(parent)
        notifyPath(path)
        return path
    }

    override fun deleteDocument(documentId: String) {
        if (!isWritable()) throw FileNotFoundException("read_only")
        val remote = remotePath(documentId)
        if (LinkDirNative.unlink(remote) != 0) {
            throw FileNotFoundException(remote)
        }
        notifyPath(remote.substringBeforeLast('/', ""))
        notifyPath(remote)
    }

    override fun renameDocument(documentId: String, displayName: String): String {
        if (!isWritable()) throw FileNotFoundException("read_only")
        val remote = remotePath(documentId)
        val parent = remote.substringBeforeLast('/', "")
        val dest = if (parent.isEmpty() || parent == remote) displayName else "$parent/$displayName"
        if (LinkDirNative.rename(remote, dest) != 0) {
            throw FileNotFoundException(remote)
        }
        notifyPath(parent)
        notifyPath(remote)
        notifyPath(dest)
        return dest
    }

    override fun getDocumentType(documentId: String): String {
        val remote = remotePath(documentId)
        return if (remote.isEmpty() || isDirectory(remote)) {
            DocumentsContract.Document.MIME_TYPE_DIR
        } else {
            mimeType(remote.substringAfterLast('/'))
        }
    }

    override fun isChildDocument(parentDocumentId: String, documentId: String): Boolean {
        val parent = remotePath(parentDocumentId)
        val child = remotePath(documentId)
        if (child.isEmpty()) return false
        if (parent.isEmpty()) return true
        return child == parent || child.startsWith("$parent/")
    }

    private fun isDirectory(documentId: String): Boolean {
        if (documentId.isEmpty()) return true
        val parent = documentId.substringBeforeLast('/', "")
        val json = LinkDirNative.listJson(parent) ?: return false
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
            if (isDir) DocumentsContract.Document.MIME_TYPE_DIR else mimeType(name),
        )
        row.add(DocumentsContract.Document.COLUMN_SIZE, size)
        row.add(DocumentsContract.Document.COLUMN_LAST_MODIFIED, modified)
        row.add(
            DocumentsContract.Document.COLUMN_FLAGS,
            documentFlags(id, isDir),
        )
    }

    private fun documentFlags(id: String, isDir: Boolean): Int {
        if (!isWritable()) {
            return 0
        }
        if (remotePath(id).isEmpty()) {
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

    private fun isWritable(): Boolean = LinkDirNative.writable() != 0

    private fun cacheFile(cacheDir: File, folder: String, documentId: String): File {
        val safe = if (documentId.isEmpty()) "root" else documentId.replace('/', '_')
        return File(File(cacheDir, folder), "$safe-${UUID.randomUUID()}")
    }

    private fun notifyPath(documentId: String) {
        val resolver = context?.contentResolver ?: return
        val id = if (documentId.isEmpty()) ROOT_DOC else documentId
        val uri = DocumentsContract.buildDocumentUri(AUTHORITY, id)
        resolver.notifyChange(uri, null)
        resolver.notifyChange(DocumentsContract.buildChildDocumentsUri(AUTHORITY, id), null)
    }

    private fun remotePath(documentId: String): String {
        return if (documentId.isEmpty() || documentId == ROOT_DOC) "" else documentId
    }

    private fun mimeType(name: String): String {
        val ext = name.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
    }

    companion object {
        private const val AUTHORITY = "app.linkdir.desktop.documents"
        private const val ROOT_DOC = "root"
        private val ROOT_COLUMNS = arrayOf(
            DocumentsContract.Root.COLUMN_ROOT_ID,
            DocumentsContract.Root.COLUMN_DOCUMENT_ID,
            DocumentsContract.Root.COLUMN_TITLE,
            DocumentsContract.Root.COLUMN_SUMMARY,
            DocumentsContract.Root.COLUMN_FLAGS,
            DocumentsContract.Root.COLUMN_MIME_TYPES,
            DocumentsContract.Root.COLUMN_ICON,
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
        return if (language.startsWith("zh")) "莲匣" else "LinkDir"
    }

    private fun rootSummary(): String {
        val language = context?.resources?.configuration?.locales?.get(0)?.language
            ?: java.util.Locale.getDefault().language
        return if (language.startsWith("zh")) "已连接的共享文件夹" else "Connected shared folder"
    }
}
