package app.linkdisk.desktop

import android.app.Application

class LinkDiskApp : Application() {
    override fun onCreate() {
        super.onCreate()
        instance = this
        System.loadLibrary("linkdisk_desktop_lib")
        LinkDiskNative.setStorage(filesDir.absolutePath)
        LinkDiskNative.restore()
    }

    companion object {
        lateinit var instance: LinkDiskApp
            private set
    }
}
