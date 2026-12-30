; Smart Price Display — установщик (Inno Setup 6.7)
; Сборка: ISCC.exe installer\setup.iss   (перед этим — cargo build --release)
#define Ver "1.1.1"
#ifndef Exe
  #define Exe "..\target\release\SmartPriceDisplay.exe"
#endif
[Setup]
AppId={{6E0D7C1B-7A34-4C7B-9C55-2F1B5A7D9E41}
AppName=Smart Price Display
AppVersion={#Ver}
AppPublisher=zyrvane
AppComments=Сделано с помощью Claude AI
DefaultDirName={autopf}\SmartPriceDisplay
DefaultGroupName=Smart Price Display
DisableProgramGroupPage=yes
DisableDirPage=no
DisableWelcomePage=no
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\dist
OutputBaseFilename=SmartPriceDisplay_Setup
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\SmartPriceDisplay.exe
UninstallDisplayName=Smart Price Display
WizardStyle=modern
WizardImageFile=wizard.bmp
WizardSmallImageFile=wizard_small.bmp
Compression=lzma2/max
SolidCompression=yes
CloseApplications=no
VersionInfoVersion={#Ver}
VersionInfoCompany=zyrvane
VersionInfoDescription=Установка Smart Price Display

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[Tasks]
Name: "autostart"; Description: "Запускать вместе с Windows"
Name: "desktop"; Description: "Ярлык на рабочем столе"

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\INSTALL.md"; DestDir: "{app}"; DestName: "README.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\Smart Price Display"; Filename: "{app}\SmartPriceDisplay.exe"
Name: "{autodesktop}\Smart Price Display"; Filename: "{app}\SmartPriceDisplay.exe"; Tasks: desktop

[Registry]
; Запись создаётся для пользователя, под которым идёт установка. Для другой учётной записи
; автозапуск включается в программе: Настройки → Система.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "SmartPriceDisplay"; ValueData: """{app}\SmartPriceDisplay.exe"""; Tasks: autostart

[Run]
Filename: "{app}\SmartPriceDisplay.exe"; Description: "Запустить и настроить подключение"; Flags: nowait postinstall skipifsilent runasoriginaluser
; Автообновление идёт в тихом режиме: после установки программа запускается сама
Filename: "{app}\SmartPriceDisplay.exe"; Flags: nowait; Check: WizardSilent

[Code]
procedure StopApp;
var R: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/f /im SmartPriceDisplay.exe', '', SW_HIDE, ewWaitUntilTerminated, R);
  Sleep(700);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopApp;   { обновление: настройки и медиафайлы лежат отдельно и не затрагиваются }
  Result := '';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var D: String;
begin
  if Step = usUninstall then StopApp;
  if Step = usPostUninstall then begin
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'SmartPriceDisplay');
    D := ExpandConstant('{userappdata}\SmartPriceDisplay');
    if DirExists(D) and not UninstallSilent then
      if MsgBox('Удалить также настройки, рекламные материалы и журнал?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(D, True, True, True);
  end;
end;
