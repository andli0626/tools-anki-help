; AnkiHub NSIS 安装钩子：首次安装时写入三方自建内置默认配置的初始 settings.json。
; 仅在目标 settings.json 不存在时写入，覆盖安装/升级绝不覆盖用户已有设置。
; 内容为 ASCII 转义 JSON（中文用 \uXXXX），避免 NSIS 写文件编码差异；不含任何密码。
!macro NSIS_HOOK_POSTINSTALL
  CreateDirectory "$APPDATA\AnkiHub"
  IfFileExists "$APPDATA\AnkiHub\settings.json" AnkiHubSeedDefaultsSkip
    FileOpen $0 "$APPDATA\AnkiHub\settings.json" w
    FileWrite $0 '{$\r$\n'
    FileWrite $0 '  "third_party_profiles": [$\r$\n'
    FileWrite $0 '    {$\r$\n'
    FileWrite $0 '      "id": "builtin_nas_zerotier",$\r$\n'
    FileWrite $0 '      "name": "NAS \u81ea\u5efa\uff08\u8282\u70b9\u5c0f\u5b9d\uff09",$\r$\n'
    FileWrite $0 '      "url": "http://100.66.1.2:27701/",$\r$\n'
    FileWrite $0 '      "username": "843184317@qq.com",$\r$\n'
    FileWrite $0 '      "profile": "\u8d26\u6237 1",$\r$\n'
    FileWrite $0 '      "updated_at": ""$\r$\n'
    FileWrite $0 '    },$\r$\n'
    FileWrite $0 '    {$\r$\n'
    FileWrite $0 '      "id": "builtin_nas_lan",$\r$\n'
    FileWrite $0 '      "name": "NAS \u81ea\u5efa\uff08\u5bb6\u5ead\u5185\u7f51\uff09",$\r$\n'
    FileWrite $0 '      "url": "http://192.168.10.222:27701/",$\r$\n'
    FileWrite $0 '      "username": "843184317@qq.com",$\r$\n'
    FileWrite $0 '      "profile": "\u8d26\u6237 1",$\r$\n'
    FileWrite $0 '      "updated_at": ""$\r$\n'
    FileWrite $0 '    }$\r$\n'
    FileWrite $0 '  ],$\r$\n'
    FileWrite $0 '  "builtin_sync_defaults_seeded": true$\r$\n'
    FileWrite $0 '}$\r$\n'
    FileClose $0
  AnkiHubSeedDefaultsSkip:
!macroend