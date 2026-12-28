package app.linkdir.desktop

object LinkDirNative {
    external fun setStorage(path: String): Int
    external fun restore(): Int
    external fun listJson(path: String): String?
    external fun readTo(remote: String, local: String): Int
    external fun writeFrom(local: String, remote: String): Int
    external fun mkdir(path: String): Int
    external fun unlink(path: String): Int
    external fun rename(from: String, to: String): Int
    external fun writable(): Int
}
