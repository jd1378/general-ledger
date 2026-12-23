<?php

declare(strict_types=1);

namespace Compat;

use PhpParser\Node;
use PhpParser\Node\Expr;
use PhpParser\Node\Stmt;
use PhpParser\NodeTraverser;
use PhpParser\NodeVisitorAbstract;
use PhpParser\ParserFactory;
use PhpParser\PrettyPrinter\Standard;

/**
 * Line coverage of the package without pcov or xdebug: a copy of its src/
 * that marks each statement, thrown exception, match arm and arrow function
 * it runs. Coverage of the scenarios, not of a test suite.
 */
final class Coverage
{
    /** @var array<string, bool> "file:line" => ran */
    public static array $lines = [];

    public static function mark(string $line, mixed $value = null): mixed
    {
        self::$lines[$line] = true;

        return $value;
    }

    /** @return list<string> every "file:line" that can be marked */
    public static function instrument(string $src, string $out): array
    {
        $all = [];
        $parser = (new ParserFactory())->createForHostVersion();
        foreach (new \RecursiveIteratorIterator(new \RecursiveDirectoryIterator($src, \FilesystemIterator::SKIP_DOTS)) as $file) {
            $name = substr($file->getPathname(), strlen($src) + 1);
            if (preg_match('#^(AccountingServiceProvider|Facades/|Console/)#', $name)) {
                continue; // Laravel's side of the package: no scenario runs it
            }
            $visitor = new class($name) extends NodeVisitorAbstract
            {
                /** @var list<string> */
                public array $marks = [];

                public function __construct(private readonly string $name)
                {
                }

                private function call(Node $at, ?Expr $value = null): Expr
                {
                    $this->marks[] = $line = "{$this->name}:{$at->getStartLine()}";
                    $args = [new Node\Arg(new Node\Scalar\String_($line))];

                    return new Expr\StaticCall(new Node\Name\FullyQualified('Compat\Coverage'), 'mark', $value === null ? $args : [...$args, new Node\Arg($value)]);
                }

                public function leaveNode(Node $node)
                {
                    if ($node instanceof Expr\Throw_) {
                        $node->expr = $this->call($node, $node->expr);
                    } elseif ($node instanceof Expr\ArrowFunction) {
                        $node->expr = $this->call($node->expr, $node->expr);
                    } elseif ($node instanceof Node\MatchArm) {
                        $node->body = $this->call($node->body, $node->body);
                    } elseif (! $node instanceof Stmt\ClassLike && ! $node instanceof Stmt\Namespace_ && isset($node->stmts)) {
                        $stmts = [];
                        foreach ($node->stmts as $stmt) {
                            if (! $stmt instanceof Stmt\Nop) {
                                $stmts[] = new Stmt\Expression($this->call($stmt));
                            }
                            $stmts[] = $stmt;
                        }
                        $node->stmts = $stmts;
                    }

                    return null;
                }
            };
            $traverser = new NodeTraverser($visitor);
            $code = (new Standard())->prettyPrintFile($traverser->traverse($parser->parse(file_get_contents($file->getPathname()))));
            @mkdir(dirname("{$out}/{$name}"), recursive: true);
            file_put_contents("{$out}/{$name}", $code);
            array_push($all, ...$visitor->marks);
        }
        $all = array_values(array_unique($all));
        natsort($all);

        return array_values($all);
    }
}
