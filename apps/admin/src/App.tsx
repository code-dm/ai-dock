import {
  AppstoreOutlined,
  CustomerServiceOutlined,
  DashboardOutlined,
  FileTextOutlined,
  RocketOutlined,
  TeamOutlined,
} from "@ant-design/icons";
import { App as AntApp, Button, ConfigProvider, Flex, Layout, Menu, Result, Spin, Typography } from "antd";
import zhCN from "antd/locale/zh_CN";
import dayjs from "dayjs";
import "dayjs/locale/zh-cn";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { ApiError, api, setUnauthorizedHandler, type Me } from "./api";
import { useAction } from "./hooks";
import { AuditPage } from "./pages/Audit";
import { GroupsPage } from "./pages/Groups";
import { LoginPage } from "./pages/Login";
import { OverviewPage } from "./pages/Overview";
import { PasswordDialog } from "./pages/Password";
import { ReleasesPage } from "./pages/Releases";
import { SupportPage } from "./pages/Support";
import { ToolsPage } from "./pages/Tools";

dayjs.locale("zh-cn");

const PAGES: { key: string; label: string; icon: ReactNode; page: ReactNode }[] = [
  { key: "overview", label: "概览", icon: <DashboardOutlined />, page: <OverviewPage /> },
  { key: "support", label: "客服信息", icon: <CustomerServiceOutlined />, page: <SupportPage /> },
  { key: "groups", label: "交流群", icon: <TeamOutlined />, page: <GroupsPage /> },
  { key: "tools", label: "工具展示", icon: <AppstoreOutlined />, page: <ToolsPage /> },
  { key: "releases", label: "版本发布", icon: <RocketOutlined />, page: <ReleasesPage /> },
  { key: "audit", label: "操作日志", icon: <FileTextOutlined />, page: <AuditPage /> },
];

const currentPage = () => {
  const key = window.location.hash.slice(1);
  return PAGES.find((p) => p.key === key) ?? PAGES[0];
};

export function Root() {
  return (
    <ConfigProvider locale={zhCN}>
      <AntApp>
        <Session />
      </AntApp>
    </ConfigProvider>
  );
}

/** 刷新页面后先查询是否已登录，再决定显示登录页还是后台。 */
function Session() {
  const [me, setMe] = useState<Me | null>();
  const [error, setError] = useState<string>();
  const check = useCallback(() => {
    setError(undefined);
    api.me().then(setMe, (e: Error) => {
      if (e instanceof ApiError && e.status === 401) setMe(null);
      else setError(e.message);
    });
  }, []);
  useEffect(() => {
    setUnauthorizedHandler(() => setMe(null));
    check();
  }, [check]);

  if (me) return <Shell me={me} onLogout={() => setMe(null)} />;
  if (me === null) return <LoginPage onLogin={setMe} />;
  if (error) {
    return (
      <Result status="warning" title={error} extra={<Button onClick={check}>重试</Button>} />
    );
  }
  return <Spin fullscreen />;
}

function Shell({ me, onLogout }: { me: Me; onLogout: () => void }) {
  const [page, setPage] = useState(currentPage);
  const [password, setPassword] = useState(false);
  const { run } = useAction();
  useEffect(() => {
    const update = () => setPage(currentPage());
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);

  return (
    <Layout style={{ minHeight: "100vh" }}>
      <Layout.Sider theme="light" breakpoint="lg" collapsedWidth={64}>
        <Typography.Title level={4} style={{ margin: 16, whiteSpace: "nowrap", overflow: "hidden" }}>
          <img src="/icon.svg" alt="" width={32} style={{ verticalAlign: "middle", marginRight: 10 }} />
          AIDock
        </Typography.Title>
        <Menu
          mode="inline"
          selectedKeys={[page.key]}
          items={PAGES.map(({ key, label, icon }) => ({ key, label, icon }))}
          onClick={({ key }) => {
            window.location.hash = key;
          }}
        />
      </Layout.Sider>
      <Layout>
        <Flex justify="end" align="center" gap="small" style={{ padding: "12px 24px" }}>
          <Typography.Text type="secondary">{me.username}</Typography.Text>
          <Button type="text" onClick={() => setPassword(true)}>
            修改密码
          </Button>
          <Button
            type="text"
            onClick={async () => {
              if (await run(api.logout, "已退出登录")) onLogout();
            }}
          >
            退出登录
          </Button>
        </Flex>
        <Layout.Content style={{ padding: "0 24px 24px" }}>{page.page}</Layout.Content>
      </Layout>
      {password && <PasswordDialog onClose={() => setPassword(false)} />}
    </Layout>
  );
}
