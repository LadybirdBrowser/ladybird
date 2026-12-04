[Registry]
Root: HKA; Subkey: "Software\Classes\{#ProgId}"; ValueType: string; ValueName: ""; ValueData: "{#ApplicationName} HTML Document"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\{#ProgId}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{#InstalledBrowser},0"
Root: HKA; Subkey: "Software\Classes\{#ProgId}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{#InstalledBrowser}"" -- ""%1"""
Root: HKA; Subkey: "Software\Classes\.htm\OpenWithProgids"; ValueType: string; ValueName: "{#ProgId}"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.html\OpenWithProgids"; ValueType: string; ValueName: "{#ProgId}"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.xht\OpenWithProgids"; ValueType: string; ValueName: "{#ProgId}"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.xhtml\OpenWithProgids"; ValueType: string; ValueName: "{#ProgId}"; ValueData: ""; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}"; ValueType: string; ValueName: ""; ValueData: "{#ApplicationName}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{#InstalledBrowser},0"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{#InstalledBrowser}"""
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "{#ApplicationName}"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "{#ApplicationDescription}"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{#InstalledBrowser},0"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities\URLAssociations"; ValueType: string; ValueName: "http"; ValueData: "{#ProgId}"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities\URLAssociations"; ValueType: string; ValueName: "https"; ValueData: "{#ProgId}"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities\FileAssociations"; ValueType: string; ValueName: ".htm"; ValueData: "{#ProgId}"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities\FileAssociations"; ValueType: string; ValueName: ".html"; ValueData: "{#ProgId}"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities\FileAssociations"; ValueType: string; ValueName: ".xht"; ValueData: "{#ProgId}"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities\FileAssociations"; ValueType: string; ValueName: ".xhtml"; ValueData: "{#ProgId}"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities\StartMenu"; ValueType: string; ValueName: "StartMenuInternet"; ValueData: "{#ApplicationName}"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "{#ApplicationName}"; ValueData: "Software\Clients\StartMenuInternet\{#ApplicationName}\Capabilities"; Flags: uninsdeletevalue
