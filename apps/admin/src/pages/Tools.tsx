import { ArrowDownOutlined, ArrowUpOutlined } from "@ant-design/icons";
import { Button, Select, Switch, Table, Tag, Typography } from "antd";
import { api, type Category, type Tool, type ToolInput } from "../api";
import { useAction, useLoad } from "../hooks";
import { CATEGORIES, categoryLabel, options } from "../labels";
import { useState } from "react";
import { Page } from "../ui";

export function ToolsPage() {
  const { data, setData, error, loading, reload } = useLoad(api.tools);
  const [dirty, setDirty] = useState(false);
  const { busy, run } = useAction();
  const tools = data ?? [];

  const update = (next: Tool[]) => {
    setData(next);
    setDirty(true);
  };
  const edit = (id: string, patch: Partial<ToolInput>) =>
    update(tools.map((t) => (t.id === id ? { ...t, ...patch } : t)));
  const move = (from: number, to: number) => {
    const next = [...tools];
    next.splice(to, 0, ...next.splice(from, 1));
    update(next);
  };
  const save = async () => {
    const input = tools.map(({ id, enabled, featured, category }) => ({ id, enabled, featured, category }));
    if (await run(() => api.saveTools(input), "已保存，客户端会在几分钟内更新")) {
      setDirty(false);
      void reload();
    }
  };

  return (
    <Page
      title="工具展示"
      error={error}
      extra={
        <Button type="primary" disabled={!dirty} loading={busy} onClick={save}>
          保存
        </Button>
      }
    >
      <Typography.Text type="secondary">
        这里只控制工具怎么显示。工具的下载地址和安装方式来自已签名的清单，不能在后台修改。
      </Typography.Text>
      <Table
        rowKey="id"
        loading={loading}
        dataSource={tools}
        pagination={false}
        scroll={{ x: "max-content" }}
        columns={[
          {
            title: "顺序",
            key: "order",
            render: (_, t, i) => (
              <>
                <Button
                  type="text"
                  icon={<ArrowUpOutlined />}
                  aria-label={`上移 ${t.name ?? t.id}`}
                  disabled={i === 0}
                  onClick={() => move(i, i - 1)}
                />
                <Button
                  type="text"
                  icon={<ArrowDownOutlined />}
                  aria-label={`下移 ${t.name ?? t.id}`}
                  disabled={i === tools.length - 1}
                  onClick={() => move(i, i + 1)}
                />
              </>
            ),
          },
          {
            title: "工具",
            key: "name",
            render: (_, t) => (t.name ? `${t.name}（${t.id}）` : <>{t.id} <Tag>清单里没有</Tag></>),
          },
          {
            title: "显示",
            key: "enabled",
            render: (_, t) => (
              <Switch
                aria-label={`显示 ${t.name ?? t.id}`}
                checked={t.enabled}
                onChange={(enabled) => edit(t.id, { enabled })}
              />
            ),
          },
          {
            title: "推荐",
            key: "featured",
            render: (_, t) => (
              <Switch
                aria-label={`推荐 ${t.name ?? t.id}`}
                checked={t.featured}
                onChange={(featured) => edit(t.id, { featured })}
              />
            ),
          },
          {
            title: "分类",
            key: "category",
            render: (_, t) => (
              <Select<Category | "">
                aria-label={`${t.name ?? t.id} 的分类`}
                style={{ width: 180 }}
                value={t.category ?? ""}
                onChange={(c) => edit(t.id, { category: c || null })}
                options={[
                  { value: "", label: `默认（${categoryLabel(t.catalog_category)}）` },
                  ...options(CATEGORIES),
                ]}
              />
            ),
          },
        ]}
      />
    </Page>
  );
}
