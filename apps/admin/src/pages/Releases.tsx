import { PlusOutlined } from "@ant-design/icons";
import { Button, Form, Input, Modal, Popconfirm, Slider, Switch, Table, Tag, Typography } from "antd";
import { useState } from "react";
import { api, type NewRelease, type Release, type ReleasePatch } from "../api";
import { useAction, useLoad } from "../hooks";
import { formatTime } from "../labels";
import { Page } from "../ui";

export function ReleasesPage() {
  const { data, error, loading, reload } = useLoad(api.releases);
  const [creating, setCreating] = useState(false);
  const [editing, setEditing] = useState<Release>();
  const { run } = useAction();
  const act = async (action: () => Promise<unknown>, done: string) => {
    if (await run(action, done)) void reload();
  };

  return (
    <Page
      title="版本发布"
      error={error}
      extra={
        <Button type="primary" icon={<PlusOutlined />} onClick={() => setCreating(true)}>
          登记新版本
        </Button>
      }
    >
      <Typography.Text type="secondary">
        安装包由 CI 构建并签名。这里只决定把哪个版本推送给多少用户；下线不会让已经更新的用户退回旧版本。
      </Typography.Text>
      <Table
        rowKey="id"
        loading={loading}
        dataSource={data}
        pagination={false}
        scroll={{ x: "max-content" }}
        expandable={{
          expandedRowRender: (r) => (
            <>
              <Typography.Paragraph style={{ whiteSpace: "pre-wrap" }}>
                {r.notes || "没有填写更新说明"}
              </Typography.Paragraph>
              {Object.entries(r.platforms).map(([name, p]) => (
                <div key={name}>
                  {name}：{p.url}
                </div>
              ))}
            </>
          ),
        }}
        columns={[
          { title: "版本", dataIndex: "version" },
          {
            title: "状态",
            key: "status",
            render: (_, r) => (
              <>
                {r.published ? <Tag color="success">已发布</Tag> : <Tag>未发布</Tag>}
                {r.mandatory && <Tag color="error">强制更新</Tag>}
              </>
            ),
          },
          { title: "灰度比例", dataIndex: "rollout_percent", render: (v: number) => `${v}%` },
          { title: "登记时间", dataIndex: "created_at", render: formatTime },
          {
            title: "操作",
            key: "actions",
            render: (_, r) => (
              <>
                <Popconfirm
                  title={
                    r.published
                      ? `下线 ${r.version}？还没有更新的用户不会再收到它。`
                      : `发布 ${r.version}？将推送给 ${r.rollout_percent}% 的用户。`
                  }
                  onConfirm={() =>
                    act(
                      () => api.updateRelease(r.id, { published: !r.published }),
                      r.published ? "已下线" : "已发布",
                    )
                  }
                >
                  <Button type="link">{r.published ? "下线" : "发布"}</Button>
                </Popconfirm>
                <Button type="link" onClick={() => setEditing(r)}>
                  设置
                </Button>
                <Popconfirm
                  title={`删除 ${r.version}？`}
                  disabled={r.published}
                  onConfirm={() => act(() => api.deleteRelease(r.id), "已删除")}
                >
                  <Button type="link" danger disabled={r.published}>
                    删除
                  </Button>
                </Popconfirm>
              </>
            ),
          },
        ]}
      />
      {creating && (
        <CreateDialog
          onClose={(changed) => {
            setCreating(false);
            if (changed) void reload();
          }}
        />
      )}
      {editing && (
        <SettingsDialog
          release={editing}
          onClose={(changed) => {
            setEditing(undefined);
            if (changed) void reload();
          }}
        />
      )}
    </Page>
  );
}

/** 只检查大致格式，详细校验由服务端完成。多余的字段（例如 pub_date）会忽略。 */
function parseLatest(text: string): NewRelease {
  let v: Partial<NewRelease>;
  try {
    v = JSON.parse(text);
  } catch {
    throw new Error("不是有效的 JSON，请复制 latest.json 的完整内容");
  }
  if (!v || typeof v.version !== "string" || !v.platforms || typeof v.platforms !== "object")
    throw new Error("缺少 version 或 platforms，请确认是 latest.json 的内容");
  return { version: v.version, notes: v.notes ?? "", platforms: v.platforms };
}

function CreateDialog({ onClose }: { onClose: (changed: boolean) => void }) {
  const [form] = Form.useForm<{ json: string }>();
  const { busy, run } = useAction();
  const submit = async ({ json }: { json: string }) => {
    if (await run(() => api.createRelease(parseLatest(json)), "已登记，确认无误后再发布")) onClose(true);
  };
  return (
    <Modal
      open
      title="登记新版本"
      okText="登记"
      confirmLoading={busy}
      onOk={form.submit}
      onCancel={() => onClose(false)}
    >
      <Form form={form} layout="vertical" onFinish={submit}>
        <Form.Item
          name="json"
          label="latest.json 的内容"
          extra="从 GitHub Release 下载 latest.json，用记事本打开后全部复制到这里。登记后不会马上推送给用户。"
          rules={[
            {
              validator: async (_, v: string) => {
                parseLatest(v ?? "");
              },
            },
          ]}
        >
          <Input.TextArea rows={10} style={{ fontFamily: "monospace" }} />
        </Form.Item>
      </Form>
    </Modal>
  );
}

function SettingsDialog({ release, onClose }: { release: Release; onClose: (changed: boolean) => void }) {
  const [form] = Form.useForm<ReleasePatch>();
  const { busy, run } = useAction();
  const submit = async (patch: ReleasePatch) => {
    if (await run(() => api.updateRelease(release.id, patch), "已保存")) onClose(true);
  };
  return (
    <Modal
      open
      title={`设置 ${release.version}`}
      okText="保存"
      confirmLoading={busy}
      onOk={form.submit}
      onCancel={() => onClose(false)}
    >
      <Form
        form={form}
        layout="vertical"
        initialValues={{ rollout_percent: release.rollout_percent, mandatory: release.mandatory }}
        onFinish={submit}
      >
        <Form.Item
          name="rollout_percent"
          label="灰度比例"
          extra="先推送给一部分用户，确认没有问题再调到 100%。调高比例时，已经收到的用户不受影响。"
        >
          <Slider min={0} max={100} marks={{ 0: "0%", 10: "10%", 50: "50%", 100: "100%" }} />
        </Form.Item>
        <Form.Item
          name="mandatory"
          label="强制更新"
          valuePropName="checked"
          extra="比它旧的客户端会一直显示“请尽快更新”的醒目提醒，但仍然可以使用。只在旧版本有严重问题时打开。"
        >
          <Switch />
        </Form.Item>
      </Form>
    </Modal>
  );
}
