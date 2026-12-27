using System;
using System.ComponentModel;
using System.Drawing;
using System.IO;
using System.Windows.Forms;

namespace ReefSetup
{
    internal sealed class Wizard : Form
    {
        private static readonly Color Ink = Color.FromArgb(32, 51, 74);
        private static readonly Color Muted = Color.FromArgb(78, 100, 126);
        private static readonly Color Blue = Color.FromArgb(18, 108, 218);
        private static readonly Color Red = Color.FromArgb(178, 56, 53);
        private static readonly Color Line = Color.FromArgb(209, 221, 234);

        private readonly Label heading;
        private readonly Label description;
        private readonly TableLayoutPanel options;
        private readonly TextBox location = new TextBox();
        private readonly CheckBox extra = new CheckBox();
        private readonly Button next;
        private readonly Button cancel;
        private readonly ProgressBar progress = new ProgressBar();
        private bool busy;
        private bool finished;

#if UNINSTALLER
        private const string Verb = "卸载";
#else
        private bool upgrading;
        private string Verb { get { return upgrading ? "升级" : "安装"; } }
        private readonly RadioButton current = new RadioButton();
        private readonly RadioButton everyone = new RadioButton();
        private readonly Label scopeHint;
        private readonly Button browse;
        private readonly string[] registered = { Registration.Location(false), Registration.Location(true) };
        private readonly string[] paths = new string[2];
        private int scope;
#endif

        public Wizard(bool? preferredScope = null)
        {
            SuspendLayout();
            AutoScaleDimensions = new SizeF(96F, 96F);
            AutoScaleMode = AutoScaleMode.Dpi;
            Font = new Font("Microsoft YaHei UI", 9.5F);
            Text = "ReefSSH " + Verb + "程序";
            Icon = System.Drawing.Icon.ExtractAssociatedIcon(Application.ExecutablePath);
            ForeColor = Ink;
            BackColor = Color.White;
            FormBorderStyle = FormBorderStyle.FixedDialog;
            MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            ClientSize = new Size(566, 406);

            var viewport = new Panel { Dock = DockStyle.Fill, AutoScroll = true };
            var body = Stack();
            body.Padding = new Padding(26, 22, 26, 12);
            heading = Paragraph(Verb + " ReefSSH", Ink, 5);
            heading.Font = new Font(Font.FontFamily, 17F, FontStyle.Bold);
            description = Paragraph("", Muted, 20);
            body.Controls.Add(heading);
            body.Controls.Add(description);
            options = Stack();
            body.Controls.Add(options);

            location.AccessibleName = "安装目录";
            location.Dock = DockStyle.Fill;
            location.Margin = new Padding(0, 4, 0, 4);
            location.BackColor = Color.White;
            location.ForeColor = Ink;
            location.WordWrap = false;
            extra.AutoSize = true;
            extra.Margin = new Padding(0, 8, 0, 8);

#if UNINSTALLER
            bool all = Engine.InstalledForAll;
            description.Text = all
                ? "此操作将为所有用户移除应用，Windows 可能要求管理员授权。"
                : "此操作将移除当前用户安装的应用。默认保留个人数据。";
            options.Controls.Add(Paragraph("安装范围　" + (all ? "所有用户" : "当前用户"), Ink, 14));
            options.Controls.Add(Paragraph("安装目录", Muted, 2));
            location.ReadOnly = true;
            location.Text = Engine.InstalledPath;
            options.Controls.Add(location);
            extra.Text = "同时删除当前用户的 ReefSSH 数据";
            extra.CheckedChanged += delegate { extra.ForeColor = extra.Checked ? Red : Ink; };
            options.Controls.Add(extra);
            options.Controls.Add(Paragraph(
                "勾选后会删除已保存的连接、主机指纹、进程备注、命令组、命令历史、缓存和未完成的传输记录。独立插件、外部下载文件和其他用户的数据会保留。",
                Muted, 0));
            next = MakeButton("卸载", Red);
#else
            description.Visible = false;
            options.Controls.Add(Paragraph("安装范围", Ink, 7));
            var scopes = new FlowLayoutPanel {
                Dock = DockStyle.Top, AutoSize = true, WrapContents = false, Margin = Padding.Empty
            };
            current.Text = "当前用户";
            everyone.Text = "所有用户";
            current.AutoSize = everyone.AutoSize = true;
            current.Margin = new Padding(0, 0, 30, 0);
            everyone.Margin = Padding.Empty;
            scopes.Controls.Add(current);
            scopes.Controls.Add(everyone);
            options.Controls.Add(scopes);
            scopeHint = Paragraph("", Muted, 16);
            scopeHint.Margin = new Padding(0, 6, 0, 16);
            options.Controls.Add(scopeHint);
            options.Controls.Add(Paragraph("安装目录", Ink, 3));
            var row = new TableLayoutPanel {
                Dock = DockStyle.Top, AutoSize = true, ColumnCount = 2,
                RowCount = 1, Margin = Padding.Empty
            };
            row.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100F));
            row.ColumnStyles.Add(new ColumnStyle(SizeType.AutoSize));
            browse = MakeButton("浏览…", Color.White);
            browse.Click += Browse;
            row.Controls.Add(location, 0, 0);
            row.Controls.Add(browse, 1, 0);
            options.Controls.Add(row);
            location.AccessibleDescription = "安装路径以 ReefSSH 结尾";
            extra.Text = "完成后立即启动 ReefSSH";
            extra.Visible = false;
            body.Controls.Add(extra);
            next = MakeButton("安装", Blue);
            AcceptButton = next;
            everyone.Checked = Engine.SelectAllUsers(registered[0], registered[1], preferredScope);
            current.Checked = !everyone.Checked;
            everyone.CheckedChanged += delegate { UpdateScope(); };
            UpdateScope();
#endif
            next.Click += Proceed;
            cancel = MakeButton("取消", Color.White);
            cancel.Click += delegate { if (!busy) Close(); };
            CancelButton = cancel;

            progress.Style = ProgressBarStyle.Marquee;
            progress.MarqueeAnimationSpeed = 30;
            progress.Dock = DockStyle.Top;
            progress.Height = 6;
            progress.Visible = false;
            body.Controls.Add(progress);
            viewport.Controls.Add(body);
            var footer = new FlowLayoutPanel {
                Dock = DockStyle.Bottom, FlowDirection = FlowDirection.RightToLeft,
                BackColor = Color.FromArgb(244, 247, 250), Height = 68,
                Padding = new Padding(0, 17, 26, 0), TabIndex = 1
            };
            footer.Controls.Add(next);
            footer.Controls.Add(cancel);
            Controls.Add(viewport);
            Controls.Add(footer);
            ResumeLayout(true);
        }

        private static TableLayoutPanel Stack()
        {
            var panel = new TableLayoutPanel {
                Dock = DockStyle.Top, AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink,
                Margin = Padding.Empty, ColumnCount = 1
            };
            panel.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100F));
            return panel;
        }

        private static Label Paragraph(string text, Color color, int spacing)
        {
            return new Label {
                Text = text, ForeColor = color, UseMnemonic = false,
                AutoSize = true, Dock = DockStyle.Fill, Margin = new Padding(0, 0, 0, spacing)
            };
        }

        private static Button MakeButton(string text, Color fill)
        {
            var button = new Button {
                Text = text, FlatStyle = FlatStyle.Flat, BackColor = fill,
                ForeColor = fill == Color.White ? Ink : Color.White,
                Size = new Size(88, 34), Margin = new Padding(10, 0, 0, 0)
            };
            button.FlatAppearance.BorderColor = fill == Color.White ? Line : fill;
            button.FlatAppearance.MouseOverBackColor = fill == Color.White
                ? Color.FromArgb(232, 242, 255) : ControlPaint.Dark(fill, 0.12F);
            return button;
        }

        protected override void OnShown(EventArgs e)
        {
            base.OnShown(e);
            var area = Screen.FromControl(this).WorkingArea;
            if (Height > area.Height || Width > area.Width) {
                Size = new Size(Math.Min(Width, area.Width), Math.Min(Height, area.Height));
                CenterToScreen();
            }
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            base.OnFormClosing(e);
            if (busy && e.CloseReason == CloseReason.UserClosing) e.Cancel = true;
        }

#if !UNINSTALLER
        private void UpdateScope()
        {
            if (!upgrading) paths[scope] = location.Text;
            scope = everyone.Checked ? 1 : 0;
            upgrading = registered[scope] != null;
            location.Text = registered[scope] ?? (String.IsNullOrWhiteSpace(paths[scope])
                ? Engine.DefaultPath(everyone.Checked) : paths[scope]);
            location.ReadOnly = upgrading;
            browse.Enabled = !upgrading;
            Text = "ReefSSH " + Verb + "程序";
            heading.Text = Verb + " ReefSSH";
            next.Text = Verb;
            description.Text = upgrading
                ? "检测到已有安装。请先退出 ReefSSH。升级保留连接、设置、插件和传输记录。"
                : "";
            description.Visible = upgrading;
            scopeHint.Text = everyone.Checked
                ? "Program Files 目录，需要管理员权限"
                : "个人目录，无需管理员权限";
        }

        private void Browse(object sender, EventArgs args)
        {
            using (var picker = new FolderBrowserDialog()) {
                picker.Description = "请选择父目录，应用将安装到其中的 ReefSSH 文件夹。";
                // The picker must remain usable even when the typed path is malformed.
                try {
                    string parent = Path.GetDirectoryName(location.Text.Trim());
                    if (Directory.Exists(parent)) picker.SelectedPath = parent;
                } catch (ArgumentException) {
                } catch (NotSupportedException) {
                } catch (PathTooLongException) { }
                if (picker.ShowDialog(this) != DialogResult.OK) return;
                string folder = picker.SelectedPath;
                try {
                    if (!String.Equals(Path.GetFileName(folder), "ReefSSH", StringComparison.OrdinalIgnoreCase))
                        folder = Path.Combine(folder, "ReefSSH");
                    location.Text = Engine.Validate(folder, everyone.Checked);
                    location.SelectionStart = location.Text.Length;
                    location.ScrollToCaret();
                } catch (Exception error) { ShowError("无法使用这个目录", error); }
            }
        }
#endif

        private void Proceed(object sender, EventArgs args)
        {
            if (busy) return;
            if (finished) {
#if !UNINSTALLER
                if (extra.Checked) {
                    try { Engine.Launch(location.Text); }
                    catch (Exception error) {
                        extra.Checked = false;
                        ShowError("安装已完成，但无法启动 ReefSSH", error);
                        return;
                    }
                }
#endif
                Close();
                return;
            }

#if UNINSTALLER
            bool removeData = extra.Checked;
            if (removeData && MessageBox.Show(this,
                "删除当前用户的连接、主机指纹、备注、命令组、历史、缓存和未完成的传输记录后，将无法撤销。\n\n确认删除这些数据并卸载 ReefSSH 吗？",
                "确认删除个人数据", MessageBoxButtons.YesNo, MessageBoxIcon.Warning,
                MessageBoxDefaultButton.Button2) != DialogResult.Yes) return;
            Run(delegate { Engine.Uninstall(removeData); }, removeData
                ? "已移除应用和当前用户的应用数据。"
                : "已移除应用。当前用户的应用数据已保留。");
#else
            bool all = everyone.Checked;
            string destination;
            try {
                destination = Engine.Validate(location.Text.Trim(), all);
                location.Text = destination;
            } catch (Exception error) {
                ShowError("请检查安装目录", error);
                location.Focus();
                return;
            }
            bool upgrade = upgrading;
            Run(delegate { Engine.Install(destination, all, upgrade); },
                upgrade ? "已在原位置升级，个人数据和插件已保留。\n" + destination : "已安装到 " + destination);
#endif
        }

        private void Run(Action action, string result)
        {
            string previous = description.Text;
            busy = true;
            description.Visible = true;
            next.Enabled = cancel.Enabled = options.Enabled = false;
            progress.Visible = true;
            description.Text = "正在" + Verb + " ReefSSH，请稍候…";
            var worker = new BackgroundWorker();
            worker.DoWork += delegate { action(); };
            worker.RunWorkerCompleted += delegate(object sender, RunWorkerCompletedEventArgs args) {
                worker.Dispose();
                progress.Visible = busy = false;
                next.Enabled = cancel.Enabled = options.Enabled = true;
                if (args.Error != null) {
                    description.Text = previous;
                    description.Visible = previous.Length != 0;
                    ShowError(Verb + "未完成", args.Error);
                    return;
                }
                finished = true;
                options.Visible = cancel.Visible = false;
                heading.Text = "ReefSSH " + Verb + "完成";
                description.Text = result;
#if UNINSTALLER
                if (Engine.DataNotice != null) {
                    description.Text = "应用已卸载，部分数据已保留。";
                    MessageBox.Show(this, Engine.DataNotice, "ReefSSH", MessageBoxButtons.OK, MessageBoxIcon.Information);
                }
#endif
#if !UNINSTALLER
                extra.Checked = false;
                extra.Visible = true;
#endif
                next.Text = "完成";
                next.BackColor = next.FlatAppearance.BorderColor = Blue;
                next.FlatAppearance.MouseOverBackColor = ControlPaint.Dark(Blue, 0.12F);
                AcceptButton = next;
                next.Focus();
            };
            worker.RunWorkerAsync();
        }

        private void ShowError(string title, Exception error)
        {
            var native = error.GetBaseException() as Win32Exception;
            string message = native != null && native.NativeErrorCode == 1223
                ? "已取消管理员授权。可以重试或关闭此窗口。"
                : error.Message;
            MessageBox.Show(this, message, title, MessageBoxButtons.OK, MessageBoxIcon.Warning);
        }
    }
}
