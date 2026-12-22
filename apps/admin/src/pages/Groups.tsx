import { PlusOutlined } from "@ant-design/icons";
import {
  Button,
  Checkbox,
  DatePicker,
  Flex,
  Form,
  Image,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Radio,
  Table,
  Tag,
} from "antd";
import dayjs, { type Dayjs } from "dayjs";
import { useState } from "react";
import { api, type Group, type GroupInput, type Platform, type QrKind, type UploadedImage } from "../api";
import { useAction, useLoad } from "../hooks";
import { PLATFORMS, QR_KINDS, formatTime, options } from "../labels";
import { ImageUpload, Page } from "../ui";

export function GroupsPage() {
  const { data, error, loading, reload } = useLoad(api.groups);
  const [editing, setEditing] = useState<Group | "new">();
  const { run } = useAction();
  const close = (changed: boolean) => {
    setEditing(undefined);
    if (changed) void reload();
  };

  return (
    <Page
      title="交流群"
      error={error}
      extra={
        <Button type="primary" icon={<PlusOutlined />} onClick={() => setEditing("new")}>
          新增交流群
        </Button>
      }
    >
      <Table
        rowKey="id"
        loading={loading}
        dataSource={data}
        pagination={false}
        scroll={{ x: "max-content" }}
        columns={[
          { title: "排序", dataIndex: "sort", width: 70 },
          { title: "名称", dataIndex: "name" },
          { title: "群号", dataIndex: "number", render: (v) => v ?? "—" },
          {
            title: "适用平台",
            dataIndex: "platforms",
            render: (v: Platform[]) => v.map((p) => PLATFORMS[p]).join("、"),
          },
          {
            title: "二维码",
            key: "qr",
            render: (_, g) =>
              g.qr && (
                <Flex gap="small" align="center">
                  {g.qr_image_url && <Image src={g.qr_image_url} alt={`${g.name}的二维码`} width={48} />}
                  {QR_KINDS[g.qr.kind]}
                </Flex>
              ),
          },
          {
            title: "二维码有效期",
            key: "expires",
            render: (_, g) =>
              g.qr && (
                <>
                  {g.qr.expires_at === null ? "长期有效" : `${formatTime(g.qr.expires_at)} `}
                  {g.qr_status === "expiring" && <Tag color="warning">即将过期</Tag>}
                  {g.qr_status === "expired" && <Tag color="error">已过期，不再显示</Tag>}
                </>
              ),
          },
          {
            title: "操作",
            key: "actions",
            render: (_, g) => (
              <>
                <Button type="link" onClick={() => setEditing(g)}>
                  编辑
                </Button>
                <Popconfirm
                  title={`删除“${g.name}”？`}
                  onConfirm={async () => {
                    if (await run(() => api.deleteGroup(g.id), "已删除")) void reload();
                  }}
                >
                  <Button type="link" danger>
                    删除
                  </Button>
                </Popconfirm>
              </>
            ),
          },
        ]}
      />
      {editing && <GroupDialog group={editing === "new" ? null : editing} onClose={close} />}
    </Page>
  );
}

interface Values {
  name: string;
  number: string | null;
  platforms: Platform[];
  sort: number | null;
  kind: QrKind | "none";
  image?: UploadedImage | null;
  expires?: Dayjs | null;
}

const toValues = (g: Group | null): Values =>
  g
    ? {
        name: g.name,
        number: g.number,
        platforms: g.platforms,
        sort: g.sort,
        kind: g.qr?.kind ?? "none",
        image: g.qr && { id: g.qr.image, url: g.qr_image_url ?? "" },
        expires: g.qr?.expires_at ? dayjs.unix(g.qr.expires_at) : null,
      }
    : { name: "", number: null, platforms: ["macos", "windows"], sort: 0, kind: "wecom" };

const toInput = (v: Values): GroupInput => ({
  name: v.name,
  number: v.number,
  platforms: v.platforms,
  sort: v.sort ?? 0,
  qr:
    v.kind !== "none" && v.image
      ? { kind: v.kind, image: v.image.id, expires_at: v.expires?.unix() ?? null }
      : null,
});

function GroupDialog({ group, onClose }: { group: Group | null; onClose: (changed: boolean) => void }) {
  const [form] = Form.useForm<Values>();
  const kind = Form.useWatch("kind", form) ?? toValues(group).kind;
  const { busy, run } = useAction();
  const submit = async (v: Values) => {
    if (await run(() => api.saveGroup(group?.id ?? null, toInput(v)), "已保存，客户端会在几分钟内更新"))
      onClose(true);
  };
  return (
    <Modal
      open
      title={group ? "编辑交流群" : "新增交流群"}
      okText="保存"
      confirmLoading={busy}
      onOk={form.submit}
      onCancel={() => onClose(false)}
    >
      <Form form={form} layout="vertical" initialValues={toValues(group)} onFinish={submit}>
        <Form.Item name="name" label="名称" rules={[{ required: true, whitespace: true, message: "请填写群名称" }]}>
          <Input maxLength={50} />
        </Form.Item>
        <Form.Item name="number" label="群号">
          <Input maxLength={64} />
        </Form.Item>
        <Form.Item name="platforms" label="适用平台" rules={[{ required: true, message: "请至少选择一个平台" }]}>
          <Checkbox.Group options={options(PLATFORMS)} />
        </Form.Item>
        <Form.Item name="sort" label="排序" extra="数字小的排在前面。">
          <InputNumber precision={0} min={-9999} max={9999} />
        </Form.Item>
        <Form.Item
          name="kind"
          label="二维码类型"
          extra={
            kind === "wecom"
              ? "推荐：长期有效，不需要定期更换。"
              : kind === "group" && "普通群二维码只有 7 天有效期，过期后客户端会自动隐藏，到期前 2 天在“概览”提醒。"
          }
        >
          <Radio.Group options={[...options(QR_KINDS), { value: "none", label: "不放二维码" }]} />
        </Form.Item>
        {kind !== "none" && (
          <>
            <Form.Item name="image" label="二维码图片" rules={[{ required: true, message: "请上传二维码" }]}>
              <ImageUpload />
            </Form.Item>
            <Form.Item
              name="expires"
              label="过期时间"
              extra={kind === "group" ? "按二维码图片上写的日期填写。" : "长期有效就不用填。"}
              required={kind === "group"}
              dependencies={["kind"]}
              rules={[
                ({ getFieldValue }) => ({
                  validator: async (_, v) => {
                    if (!v && getFieldValue("kind") === "group")
                      throw new Error("普通群二维码必须填写过期时间");
                  },
                }),
              ]}
            >
              <DatePicker showTime={{ format: "HH:mm" }} format="YYYY-MM-DD HH:mm" />
            </Form.Item>
          </>
        )}
      </Form>
    </Modal>
  );
}
