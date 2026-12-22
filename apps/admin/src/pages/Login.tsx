import { Alert, Button, Card, Flex, Form, Input } from "antd";
import { useState } from "react";
import { api, type Me } from "../api";

export function LoginPage({ onLogin }: { onLogin: (me: Me) => void }) {
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const submit = async ({ username, password }: { username: string; password: string }) => {
    setBusy(true);
    setError(undefined);
    try {
      onLogin(await api.login(username, password));
    } catch (e) {
      setError((e as Error).message);
      setBusy(false);
    }
  };
  return (
    <Flex justify="center" align="center" style={{ minHeight: "100vh", background: "#f5f5f5" }}>
      <Card
        title={
          <Flex align="center" gap={10}>
            <img src="/icon.svg" alt="" width={28} />
            AIDock 管理后台
          </Flex>
        }
        style={{ width: 360 }}
      >
        <Form layout="vertical" requiredMark={false} onFinish={submit}>
          {error && (
            <Form.Item>
              <Alert type="error" showIcon title={error} />
            </Form.Item>
          )}
          <Form.Item name="username" label="用户名" rules={[{ required: true, message: "请输入用户名" }]}>
            <Input autoComplete="username" autoFocus />
          </Form.Item>
          <Form.Item name="password" label="密码" rules={[{ required: true, message: "请输入密码" }]}>
            <Input.Password autoComplete="current-password" />
          </Form.Item>
          <Button type="primary" htmlType="submit" block loading={busy}>
            登录
          </Button>
        </Form>
      </Card>
    </Flex>
  );
}
