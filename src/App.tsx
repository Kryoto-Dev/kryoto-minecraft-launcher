import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { Plus, RotateCcw } from '@/ui/pixel-icons'
import { PixelScene } from '@/ui/pixel-scene'
import { ACTION_FAILED_EVENT, Busy, Button } from '@/ui'
import { Toasts, toast, toastError } from '@/ui/Toasts'
import { api, type AppInfo, type GameState, type Instance, type Settings, type VersionList } from '@/lib/api'
import { App as AppCtx, useApp } from '@/lib/app-context'
import { errorText, isTauri, on } from '@/lib/bridge'
import { applyLook } from '@/lib/look'
import { splitModpacks } from '@/lib/modpack'
import { live, startLive, useInstances, useTasks } from '@/lib/store'
import { minimizeWindow, showWindow } from '@/lib/window'
import { ProfileDialog, ProfileMenu } from '@/profiles/Profiles'
import { setProfilePrompt } from '@/profiles/require'
import { Welcome } from '@/boot/Welcome'
import { Mobs } from '@/mobs/Mobs'
import { DownloadsPage } from '@/downloads/DownloadsPage'
import { Home } from '@/library/Home'
import { InstancePage } from '@/library/InstancePage'
import { JoinDialog } from '@/library/JoinDialog'
import { Sidebar } from '@/library/Sidebar'
import { SettingsPage } from '@/settings/SettingsPage'
import { BottomBar } from '@/shell/BottomBar'
import { NavBar, type Tab } from '@/shell/NavBar'
import { TitleBar } from '@/shell/TitleBar'
import { UpdatePrompt } from '@/shell/UpdatePrompt'
import { NewInstanceDialog } from '@/versions/NewInstanceDialog'
import { VersionsPage } from '@/versions/VersionsPage'

export default function App() {
  const [info, setInfo] = useState<AppInfo | null>(null)
  const [settings, setSettings] = useState<Settings | null>(null)
  const [bootError, setBootError] = useState<string | null>(null)

  useEffect(() => {
    startLive()
    Promise.all([api.appInfo(), api.settings()])
      .then(([i, s]) => {
        setInfo(i)
        setSettings(s)
        applyLook(s)
      })
      .catch((e) => setBootError(errorText(e)))
      .finally(() => requestAnimationFrame(() => void showWindow()))
  }, [])

  const saveSettings = useCallback(
    async (patch: Partial<Settings>) => {
      if (!settings) return
      const next = { ...settings, ...patch }
      setSettings(next)
      applyLook(next)
      try {
        setSettings(await api.saveSettings(next))
      } catch (e) {
        toastError(e)
      }
    },
    [settings],
  )
  const ctx = useMemo(() => (info && settings ? { info, settings, saveSettings } : null), [info, settings, saveSettings])

  if (bootError) {
    return (
      <div role="alert" className="grid h-full place-content-center justify-items-center gap-4 p-8 text-center">
        <PixelScene name="loose" className="mb-2 h-[72px] w-36" />
        <h1 className="text-xl font-bold">The launcher couldn't start</h1>
        <p className="kryo-log max-w-md select-text text-xs leading-relaxed text-muted-foreground [overflow-wrap:anywhere]">{bootError}</p>
        <Button variant="primary" onClick={() => window.location.reload()}>
          <RotateCcw className="size-3.5" /> Try again
        </Button>
      </div>
    )
  }
  if (!ctx) {
    return (
      <div className="grid h-full place-items-center">
        <Busy className="size-6" />
      </div>
    )
  }
  return (
    <AppCtx.Provider value={ctx}>
      <Shell />
      <Toasts />
    </AppCtx.Provider>
  )
}

function Shell() {
  const [tab, setTab] = useState<Tab>('play')
  const [selected, setSelected] = useState<string | null>(null)
  // An instance whose page should open on its log (from a "stopped" toast).
  const [showLog, setShowLog] = useState<string | null>(null)
  const [addingProfile, setAddingProfile] = useState(false)
  // A game asked to start with no profile yet: what to run once there is one.
  const [firstProfile, setFirstProfile] = useState<{ then: () => void } | null>(null)
  useEffect(() => {
    setProfilePrompt((then) => setFirstProfile({ then }))
    return () => setProfilePrompt(null)
  }, [])
  const [creating, setCreating] = useState<{ initial?: string } | null>(null)
  const [joining, setJoining] = useState<Instance | null>(null)
  const [versions, setVersions] = useState<VersionList | null>(null)
  const [versionsError, setVersionsError] = useState<string | null>(null)
  const instances = useInstances()
  const tasks = useTasks()
  const { settings, saveSettings } = useApp()

  const loadVersions = useCallback((refresh: boolean) => {
    setVersionsError(null)
    api
      .versions(refresh)
      .then(setVersions)
      .catch((e) => setVersionsError(errorText(e)))
  }, [])
  useEffect(() => loadVersions(false), [loadVersions])
  // A first start without internet: ask again as soon as there is some.
  useEffect(() => {
    if (!versionsError || versions) return
    const again = () => loadVersions(false)
    window.addEventListener('online', again)
    return () => window.removeEventListener('online', again)
  }, [versionsError, versions, loadVersions])

  // Minimize while playing, if asked to; say so when a game stops badly.
  // One listener for the app's life: the instance list changes as a game
  // stops, and listening again then could show the same stop twice.
  const latest = useRef({ afterLaunch: settings.afterLaunch, instances })
  latest.current = { afterLaunch: settings.afterLaunch, instances }
  useEffect(() => {
    let stop: (() => void) | undefined
    let cancelled = false
    void on<GameState>('game-state', (s) => {
      const { afterLaunch, instances } = latest.current
      if (s.running && afterLaunch === 'minimize') void minimizeWindow()
      if (!s.running && s.exit?.hint) {
        const name = instances?.find((i) => i.id === s.instance)?.name ?? 'Minecraft'
        toast(`${name} stopped. ${s.exit.hint}`, 'error', {
          key: `stopped-${s.instance}`,
          action: {
            label: 'Show the log',
            run: () => {
              setSelected(s.instance)
              setTab('play')
              setShowLog(s.instance)
            },
          },
        })
      }
    }).then((fn) => (cancelled ? fn() : (stop = fn)))
    return () => {
      cancelled = true
      stop?.()
    }
  }, [])

  const current = instances?.find((i) => i.id === selected) ?? null
  const openInstance = (id: string) => {
    setSelected(id)
    setTab('play')
  }
  // Without the list there is nothing to pick from: Versions says why and has Try again.
  const newInstance = (initial?: string) => {
    if (!versions && versionsError) setTab('versions')
    else setCreating({ initial })
  }
  // New instances and modpacks install on their own, with nobody waiting for
  // the answer: say so when one fails, wherever the player is by then.
  const [installing, setInstalling] = useState<string[]>([])
  useEffect(() => {
    for (const id of installing) {
      const mine = tasks.filter((t) => t.instance === id)
      const last = mine[mine.length - 1]
      const instance = instances?.find((i) => i.id === id)
      if (!last || last.state === 'running') continue
      if (last.state === 'done' && !instance?.installed) continue
      setInstalling((list) => list.filter((i) => i !== id))
      if (last.state !== 'failed') continue
      toast(`${instance?.name ?? last.title} couldn't be installed. ${last.error ?? ''}`.trim(), 'error', {
        key: `install-${id}`,
        action: { label: 'Show downloads', run: () => setTab('downloads') },
      })
    }
  }, [installing, tasks, instances])
  const working = tasks.filter((t) => t.state === 'running').length

  // A Modrinth modpack becomes an instance; its mods download, then the game.
  const importPack = useCallback(async (path?: string) => {
    try {
      const file = path ?? (await api.pickModpack())
      if (!file) return
      const created = await api.importModpack(file)
      await live.refreshInstances()
      if (!settings.firstRunDone) void saveSettings({ firstRunDone: true })
      setInstalling((list) => [...list, created.id])
      setSelected(created.id)
      setTab('play')
      toast(`Importing ${created.name}. Its mods download first, then Minecraft.`)
    } catch (e) {
      toastError(e)
    }
  }, [settings.firstRunDone, saveSettings])

  // A pressed button's work failed and nothing else caught it.
  useEffect(() => {
    const failed = (e: Event) => toastError((e as CustomEvent<unknown>).detail)
    window.addEventListener(ACTION_FAILED_EVENT, failed)
    return () => window.removeEventListener(ACTION_FAILED_EVENT, failed)
  }, [])

  // Modpacks dropped anywhere on the window are imported. Other files go to
  // the open instance's content tab, which takes them itself.
  useEffect(() => {
    if (!isTauri()) return
    let stop: (() => void) | undefined
    let cancelled = false
    void getCurrentWebview()
      .onDragDropEvent((event) => {
        if (event.payload.type !== 'drop') return
        void splitModpacks(event.payload.paths).then(({ packs }) => packs.forEach((path) => void importPack(path)))
      })
      .then((fn) => (cancelled ? fn() : (stop = fn)))
    return () => {
      cancelled = true
      stop?.()
    }
  }, [importPack])

  if (instances === null) {
    return (
      <div className="grid h-full place-items-center">
        <Busy className="size-6" />
      </div>
    )
  }

  const firstRun = !settings.firstRunDone && instances.length === 0
  return (
    <div className="flex h-full flex-col bg-background text-foreground">
      <TitleBar right={<ProfileMenu onAdd={() => setAddingProfile(true)} />} />
      {firstRun ? (
        <main className="min-h-0 grow">
          <Welcome
            versions={versions}
            versionsError={versionsError}
            onRetry={() => loadVersions(false)}
            onInstall={(v) => newInstance(v)}
            onBrowse={() => {
              void saveSettings({ firstRunDone: true })
              setTab('versions')
            }}
            onSkip={() => void saveSettings({ firstRunDone: true })}
          />
        </main>
      ) : (
        <>
          <NavBar
            current={tab}
            onChange={setTab}
            badges={{ downloads: working || undefined }}
            right={
              <Button onClick={() => newInstance()}>
                <Plus className="size-3.5" /> New instance
              </Button>
            }
          />
          <main className="relative flex min-h-0 grow">
            {tab === 'play' ? (
              <>
                <Sidebar instances={instances} selected={current?.id ?? null} onSelect={setSelected} />
                <div key={current?.id ?? 'home'} className="kryo-fade min-w-0 grow">
                  {current ? (
                    <InstancePage instance={current} showLog={showLog === current.id} onLogShown={() => setShowLog(null)} onJoin={() => setJoining(current)} onDeleted={() => setSelected(null)} />
                  ) : (
                    <Home instances={instances} versions={versions} onOpen={openInstance} onNew={newInstance} onImport={() => void importPack()} onBrowse={() => setTab('versions')} onJoin={setJoining} />
                  )}
                </div>
              </>
            ) : tab === 'versions' ? (
              <div className="kryo-fade min-w-0 grow">
                <VersionsPage versions={versions} error={versionsError} onRefresh={() => loadVersions(true)} onCreate={(v) => newInstance(v.id)} />
              </div>
            ) : tab === 'downloads' ? (
              <div className="kryo-fade min-w-0 grow">
                <DownloadsPage />
              </div>
            ) : (
              <div className="kryo-fade min-w-0 grow">
                <SettingsPage onAddProfile={() => setAddingProfile(true)} />
              </div>
            )}
            {settings.mobs ? <Mobs count={settings.mobCount} friendlyOnly={settings.friendlyOnly} /> : null}
          </main>
          <BottomBar instances={instances} onDownloads={() => setTab('downloads')} onOpen={openInstance} />
        </>
      )}

      {addingProfile ? <ProfileDialog onClose={() => setAddingProfile(false)} /> : null}
      {firstProfile ? <ProfileDialog first onClose={() => setFirstProfile(null)} onAdded={firstProfile.then} /> : null}
      {creating && versions ? (
        <NewInstanceDialog
          versions={versions}
          initial={creating.initial}
          onClose={() => setCreating(null)}
          onCreated={(i) => {
            setCreating(null)
            setInstalling((list) => [...list, i.id])
            if (!settings.firstRunDone) void saveSettings({ firstRunDone: true })
            openInstance(i.id)
          }}
        />
      ) : null}
      {joining ? <JoinDialog instance={joining} onClose={() => setJoining(null)} /> : null}
      <UpdatePrompt busy={working} />
    </div>
  )
}
