package app.linkdisk.desktop

import android.app.Application

class LinkDiskApp : Application() {
    override fun onCreate() {
        super.onCreate()
        System.loadLibrary("linkdisk_desktop_lib")
        LinkDiskNative.setStorage(filesDir.absolutePath)
        LinkDiskNative.restore()
    }
}
