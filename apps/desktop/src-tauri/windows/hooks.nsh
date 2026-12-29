; 安装 Lount 后，如果本机还没有 WinFsp，就静默安装驱动。
; WinFsp 是盘符挂载所必需的，没有它只能共享、不能把远程目录挂成盘。

!macro NSIS_HOOK_POSTINSTALL
  IfFileExists "$PROGRAMFILES32\WinFsp\bin\winfsp-x64.dll" winfsp_ready 0
  IfFileExists "$PROGRAMFILES\WinFsp\bin\winfsp-x64.dll" winfsp_ready 0
  IfFileExists "$INSTDIR\resources\winfsp-setup.msi" 0 winfsp_ready
    DetailPrint "正在安装 WinFsp 盘符驱动..."
    ExecWait 'msiexec /i "$INSTDIR\resources\winfsp-setup.msi" /qn /norestart' $0
  winfsp_ready:
  ; 局域网共享需要放行默认端口段，否则另一台电脑连不上。
  ExecWait 'netsh advfirewall firewall delete rule name="LinkDisk LAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="LinkDir LAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="Lount LAN"' $1
  ExecWait 'netsh advfirewall firewall add rule name="Lount LAN" dir=in action=allow protocol=TCP localport=17420-17440' $1
  ; 跨网连接使用随机 UDP 端口做打洞，按程序放行比固定端口更稳妥。
  ExecWait 'netsh advfirewall firewall delete rule name="LinkDisk WAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="LinkDir WAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="Lount WAN"' $1
  ExecWait 'netsh advfirewall firewall add rule name="Lount WAN" dir=in action=allow program="$INSTDIR\lount-desktop.exe" enable=yes' $1
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ExecWait 'netsh advfirewall firewall delete rule name="LinkDisk LAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="LinkDisk WAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="LinkDir LAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="LinkDir WAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="Lount LAN"' $1
  ExecWait 'netsh advfirewall firewall delete rule name="Lount WAN"' $1
!macroend
