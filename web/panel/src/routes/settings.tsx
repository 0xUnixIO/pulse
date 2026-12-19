import { Page, PageHeader } from "@/components/page"
import { AccountCard } from "@/components/settings/account-card"
import { BackupCards } from "@/components/settings/backup-cards"
import { CloudflareNote, MaxmindCard } from "@/components/settings/integration-cards"
import { DatabaseCard, NodeApplyCard } from "@/components/settings/system-cards"
import { useHashTab } from "@/components/settings/use-load"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"

const TABS = ["account", "integrations", "backup", "system"] as const
type Tab = (typeof TABS)[number]

export default function SettingsPage() {
  const [tab, setTab] = useHashTab(TABS, "account")
  return (
    <Page>
      <PageHeader title="设置" description="管理员账号、GeoIP、数据备份。每一块单独保存。" />
      <Tabs value={tab} onValueChange={(v) => setTab(v as Tab)} className="gap-4">
        <TabsList>
          <TabsTrigger value="account">账户</TabsTrigger>
          <TabsTrigger value="integrations">集成</TabsTrigger>
          <TabsTrigger value="backup">备份</TabsTrigger>
          <TabsTrigger value="system">系统</TabsTrigger>
        </TabsList>
        <TabsContent value="account" className="grid max-w-3xl gap-6">
          <AccountCard />
        </TabsContent>
        <TabsContent value="integrations" className="grid max-w-3xl gap-6">
          <MaxmindCard />
          <CloudflareNote />
        </TabsContent>
        <TabsContent value="backup" className="grid max-w-3xl gap-6">
          <BackupCards />
        </TabsContent>
        <TabsContent value="system" className="grid max-w-3xl gap-6">
          <DatabaseCard />
          <NodeApplyCard />
        </TabsContent>
      </Tabs>
    </Page>
  )
}
