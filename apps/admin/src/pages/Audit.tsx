import { Button, Flex, Table, Typography } from "antd";
import { useState } from "react";
import { api, type AuditEntry } from "../api";
import { useAction, useLoad } from "../hooks";
import { auditLabel, formatTime } from "../labels";
import { Page } from "../ui";

/** 服务端每次最多返回的条数。 */
const PAGE_SIZE = 50;

export function AuditPage() {
  const { data, error, loading } = useLoad(() => api.audit());
  const [older, setOlder] = useState<AuditEntry[]>([]);
  const [more, setMore] = useState(true);
  const { busy, run } = useAction();
  const entries = [...(data ?? []), ...older];

  const loadMore = () =>
    run(async () => {
      const next = await api.audit(entries.at(-1)?.id);
      setOlder([...older, ...next]);
      setMore(next.length === PAGE_SIZE);
    }, "已加载");

  return (
    <Page title="操作日志" error={error}>
      <Table
        rowKey="id"
        size="small"
        loading={loading}
        dataSource={entries}
        pagination={false}
        columns={[
          { title: "时间", dataIndex: "at", render: formatTime, width: 160 },
          { title: "用户", dataIndex: "actor", width: 120 },
          { title: "操作", dataIndex: "action", render: auditLabel, width: 200 },
          {
            title: "详情",
            dataIndex: "detail",
            render: (d: AuditEntry["detail"]) =>
              Object.keys(d).length > 0 && (
                <Typography.Text type="secondary" style={{ wordBreak: "break-all" }}>
                  {JSON.stringify(d)}
                </Typography.Text>
              ),
          },
        ]}
      />
      {more && (data?.length ?? 0) === PAGE_SIZE && (
        <Flex justify="center">
          <Button loading={busy} onClick={loadMore}>
            加载更早的记录
          </Button>
        </Flex>
      )}
    </Page>
  );
}
