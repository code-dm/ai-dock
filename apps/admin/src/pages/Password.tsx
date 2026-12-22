import { Form, Input, Modal } from "antd";
import { api } from "../api";
import { useAction } from "../hooks";

interface Values {
  current: string;
  next: string;
  again: string;
}

export function PasswordDialog({ onClose }: { onClose: () => void }) {
  const [form] = Form.useForm<Values>();
  const { busy, run } = useAction();
  const submit = async ({ current, next }: Values) => {
    if (await run(() => api.changePassword(current, next), "密码已修改，其他设备需要重新登录"))
      onClose();
  };
  return (
    <Modal open title="修改密码" okText="修改" confirmLoading={busy} onOk={form.submit} onCancel={onClose}>
      <Form form={form} layout="vertical" onFinish={submit}>
        <Form.Item name="current" label="当前密码" rules={[{ required: true, message: "请输入当前密码" }]}>
          <Input.Password autoComplete="current-password" />
        </Form.Item>
        <Form.Item
          name="next"
          label="新密码"
          rules={[
            { required: true, message: "请输入新密码" },
            { min: 12, message: "至少需要 12 个字符" },
          ]}
        >
          <Input.Password autoComplete="new-password" />
        </Form.Item>
        <Form.Item
          name="again"
          label="再输入一次"
          dependencies={["next"]}
          rules={[
            ({ getFieldValue }) => ({
              validator: (_, v) =>
                v === getFieldValue("next") ? Promise.resolve() : Promise.reject("两次输入的密码不一样"),
            }),
          ]}
        >
          <Input.Password autoComplete="new-password" />
        </Form.Item>
      </Form>
    </Modal>
  );
}
