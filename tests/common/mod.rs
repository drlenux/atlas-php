//! A small Yii 2 project with every kind of link that framework enrichment adds.
pub const FILES: &[(&str, &str)] = &[
    (
        "vendor/yiisoft/yii2/base/All.php",
        r#"<?php
namespace yii\base;
class BaseObject {}
class Component extends BaseObject {
  const EVENT_INIT = 'init';
  public function on($name, $handler) {}
  public function trigger($name, $event = null) {}
}
class Module extends Component {}
class Application extends Module {}
class Event extends BaseObject {
  public static function on($class, $name, $handler) {}
}
class Behavior extends BaseObject {}
class Controller extends Component {
  public $layout = 'main';
  public function render($view, $params = []) { return ''; }
}
"#,
    ),
    (
        "vendor/yiisoft/yii2/db/ActiveRecord.php",
        r#"<?php
namespace yii\db;
class ActiveRecord extends \yii\base\Component {
  public function save() { return true; }
  public static function findBySql($sql, $params = []) {}
}
"#,
    ),
    (
        "vendor/yiisoft/yii2/Yii.php",
        "<?php\nclass Yii {\n  /** @var \\yii\\base\\Application */\n  public static $app;\n}\n",
    ),
    (
        "vendor/yiisoft/yii2-queue/src/Queue.php",
        r#"<?php
namespace yii\queue;
interface JobInterface { public function execute($queue); }
class Queue extends \yii\base\Component {
  public function push($job) {}
}
"#,
    ),
    (
        "common/config/main.php",
        r#"<?php return ['components' => [
  'queue' => ['class' => \yii\queue\Queue::class],
  'mailer' => ['class' => \common\Mailer::class],
]];
"#,
    ),
    (
        "common/Mailer.php",
        r#"<?php
namespace common;
class Mailer extends \yii\base\Component {
  const EVENT_SENT = 'sent';
  public function init() { $this->on(self::EVENT_SENT, [$this, 'afterSent']); }
  public function behaviors() { return ['log' => LogBehavior::class]; }
  public function send($to) {
    $this->trigger(self::EVENT_SENT);
    $this->note($to);
    $this->missing();
    \Yii::$app->absent->run();
    return $this->guess($to);
  }
  public function guess($to) {
    $closure = function () use ($to) { return \Yii::$app->mailer->send($to); };
    if ($to) { return 'sent'; }
    return $closure();
  }
  public function afterSent() {}
}
class LogBehavior extends \yii\base\Behavior {
  public function note($text) { return 1; }
}
class SendJob implements \yii\queue\JobInterface {
  public function execute($queue) { \Yii::$app->mailer->send('x'); }
}
"#,
    ),
    (
        "common/Handlers.php",
        r#"<?php
namespace common;
use yii\base\Event;
class Handlers {
  public static function register() {
    Event::on(
      class: Mailer::class,
      name: Mailer::EVENT_SENT,
      handler: static fn(Event $event) => Handlers::onSent($event),
    );
  }
  public static function onSent(Event $event) {}
}
"#,
    ),
    (
        "common/models/User.php",
        r#"<?php
namespace common\models;
class User extends \yii\db\ActiveRecord {
  public static function tableName() { return 'public.user'; }
  public function rules() { return [[['amount', 'email'], 'safe'], ['email', 'checkEmail']]; }
  public function checkEmail($attribute) { return $this->email !== ''; }
  public function getOwner() { return $this->hasOne(User::class, ['id' => 'owner_id']); }
  public function pay($amount) {
    $this->amount = $amount;
    $this->save();
    self::findBySql('SELECT amount FROM public.user WHERE email = :e');
    return $this->owner;
  }
}
"#,
    ),
    // `total` and `log` are known only from SQL strings, `log` from two files.
    (
        "admin/Report.php",
        r#"<?php
namespace admin;
class Report {
  public function run() {
    $sum = \common\models\User::findBySql('SELECT total FROM public.user WHERE kind = 1');
    \common\models\User::findBySql('SELECT at FROM public.log');
    return $sum;
  }
}
"#,
    ),
    (
        "common/Audit.php",
        r#"<?php
namespace common;
class Audit {
  public function run() {
    \common\models\User::findBySql('SELECT at, total FROM public.log');
    return models\User::findBySql('SELECT total FROM public.user');
  }
}
"#,
    ),
    (
        "db/schema.sql",
        "CREATE TABLE public.user (id integer, amount numeric(8,2), email text);\n",
    ),
    (
        "admin/controllers/UserController.php",
        r#"<?php
namespace admin\controllers;
use common\models\User;
class UserController extends \yii\base\Controller {
  public function actionIndex() {
    $this->layout = 'plain';
    $user = new User();
    $sent = \Yii::$app->mailer->send('a');
    \Yii::$app->queue->push(new \common\SendJob());
    return $this->render('index', ['user' => $user, 'sent' => $sent]);
  }
}
"#,
    ),
    (
        "admin/views/user/index.php",
        r#"<?php
echo $user->email;
$user->pay(5);
$show = function () use ($user) { return $user->email; };
$list = ['value' => function ($user) { $copy = $user; return $user->email; }];
foreach ([1, 2] as $row) { echo $this->render('_row', ['row' => $user]); }
"#,
    ),
    (
        "admin/views/user/_row.php",
        "<?php echo $row->amount; $row->pay(1);\n",
    ),
    ("admin/views/layouts/plain.php", "<?php echo $content;\n"),
    // Sorted between the closures of a view and the view itself: they end up in separate chunks.
    (
        "common/helpers.php",
        r#"<?php
namespace between;
function a() { return 1; }
function b() { return 1; }
function c() { return 1; }
function d() { return 1; }
function e() { return 1; }
function f() { return 1; }
function g() { return 1; }
function h() { return 1; }
"#,
    ),
];
