package app.linkdisk.desktop

import android.app.Activity
import android.content.Intent
import android.os.Bundle

/// 打开系统目录选择器，把可共享的真实路径交回 Host。
class LinkDiskFolderPickerActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            addFlags(Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        }
        startActivityForResult(intent, REQUEST_TREE)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQUEST_TREE) {
            LinkDiskHost.finishPick("")
            finish()
            return
        }
        if (resultCode != RESULT_OK || data?.data == null) {
            LinkDiskHost.finishPick("")
            finish()
            return
        }
        val uri = data.data!!
        try {
            contentResolver.takePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
            )
        } catch (_: SecurityException) {
            // 有的系统不允许持久授权，后面仍按真实路径访问。
        }
        val path = LinkDiskHost.treeUriToPath(uri)
        LinkDiskHost.finishPick(path ?: "error:android_folder_unresolved")
        finish()
    }

    companion object {
        private const val REQUEST_TREE = 41
    }
}
